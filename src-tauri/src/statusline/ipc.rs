use quotapacer_bridge_protocol::{
    BridgeStatusLineMessage, StatusLineIpcIssue, UnixIpcError, MAX_IPC_MESSAGE_BYTES,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

pub type IpcMessageHandler = Arc<dyn Fn(BridgeStatusLineMessage) + Send + Sync>;

pub struct StatusLineIpcServer {
    shutdown: Arc<AtomicBool>,
    #[cfg(windows)]
    shutdown_event: usize,
    #[cfg(unix)]
    endpoint: String,
    handle: Option<JoinHandle<()>>,
}

impl StatusLineIpcServer {
    pub fn start(endpoint: String, on_message: IpcMessageHandler) -> Result<Self, UnixIpcError> {
        let shutdown = Arc::new(AtomicBool::new(false));
        #[cfg(windows)]
        {
            start_windows_pipe_server(endpoint, shutdown, on_message).map_err(|detail| {
                UnixIpcError {
                    issue: StatusLineIpcIssue::ServerStartFailed,
                    detail,
                }
            })
        }
        #[cfg(unix)]
        {
            start_unix_socket_server(endpoint, shutdown, on_message)
        }
    }

    #[cfg(test)]
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        {
            if self.shutdown_event != 0 {
                // SAFETY: Signaling our owned manual-reset event wakes the pipe server thread cleanly.
                unsafe {
                    windows_sys::Win32::System::Threading::SetEvent(self.shutdown_event as isize);
                }
            }
        }
        #[cfg(unix)]
        {
            let _ = std::os::unix::net::UnixStream::connect(&self.endpoint);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        #[cfg(windows)]
        {
            if self.shutdown_event != 0 {
                unsafe {
                    windows_sys::Win32::Foundation::CloseHandle(self.shutdown_event as isize);
                }
                self.shutdown_event = 0;
            }
        }
    }
}

impl Drop for StatusLineIpcServer {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

#[cfg(windows)]
fn start_windows_pipe_server(
    endpoint: String,
    shutdown: Arc<AtomicBool>,
    on_message: IpcMessageHandler,
) -> Result<StatusLineIpcServer, String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA,
        ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        ReadFile, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_INBOUND,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, OpenProcessToken, ResetEvent, WaitForMultipleObjects,
        WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::System::IO::{CancelIo, GetOverlappedResult, OVERLAPPED};

    fn current_user_sddl() -> Result<String, String> {
        // SAFETY: Queries current process token's User SID to construct a protected DACL
        // granting access ONLY to the current Windows user SID.
        unsafe {
            let mut token = 0isize;
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err("현재 사용자 토큰을 열 수 없습니다.".to_string());
            }
            let mut needed = 0u32;
            let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                CloseHandle(token);
                return Err("현재 사용자 SID 크기를 확인할 수 없습니다.".to_string());
            }
            let mut buffer = vec![0u8; needed as usize];
            let ok = GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut needed,
            );
            CloseHandle(token);
            if ok == 0 {
                return Err("현재 사용자 SID를 읽을 수 없습니다.".to_string());
            }
            let token_user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
            let mut sid_ptr: *mut u16 = std::ptr::null_mut();
            if ConvertSidToStringSidW(token_user.User.Sid, &mut sid_ptr) == 0 || sid_ptr.is_null() {
                return Err("사용자 SID를 문자열로 변환할 수 없습니다.".to_string());
            }
            let mut len = 0usize;
            while *sid_ptr.add(len) != 0 {
                len += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_ptr, len));
            LocalFree(sid_ptr.cast());
            // Protected DACL: ONLY current user SID has Generic All access.
            Ok(format!("D:P(A;;GA;;;{sid})"))
        }
    }

    let sddl = current_user_sddl()?;
    let shutdown_event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if shutdown_event == 0 {
        return Err("IPC 종료 이벤트를 생성할 수 없습니다.".to_string());
    }
    let shutdown_event_usize = shutdown_event as usize;
    let shutdown_for_thread = shutdown.clone();

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let handle = thread::Builder::new()
        .name("claude-statusline-ipc".to_string())
        .spawn(move || {
            let wide_sddl: Vec<u16> = OsStr::new(&sddl)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
            let sd_ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide_sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            };
            if sd_ok == 0 || sd.is_null() {
                let _ = ready_tx.send(Err("보안 설명자를 생성할 수 없습니다.".to_string()));
                return;
            }

            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let wide_pipe: Vec<u16> = OsStr::new(&endpoint)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            let pipe = unsafe {
                CreateNamedPipeW(
                    wide_pipe.as_ptr(),
                    PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    8,
                    0,
                    MAX_IPC_MESSAGE_BYTES as u32,
                    0,
                    &sa,
                )
            };
            unsafe {
                LocalFree(sd.cast());
            }
            if pipe == INVALID_HANDLE_VALUE {
                let _ = ready_tx.send(Err("Named pipe를 생성할 수 없습니다.".to_string()));
                return;
            }

            let io_event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if io_event == 0 {
                unsafe {
                    CloseHandle(pipe);
                }
                let _ = ready_tx.send(Err("IPC IO 이벤트를 생성할 수 없습니다.".to_string()));
                return;
            }

            let _ = ready_tx.send(Ok(()));

            let mut read_chunk = vec![0u8; 8192];
            while !shutdown_for_thread.load(Ordering::SeqCst) {
                unsafe {
                    ResetEvent(io_event);
                }
                let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
                overlapped.hEvent = io_event;

                let connected = unsafe { ConnectNamedPipe(pipe, &mut overlapped) };
                let ready = if connected != 0 {
                    true
                } else {
                    let err = unsafe { GetLastError() };
                    if err == ERROR_PIPE_CONNECTED {
                        true
                    } else if err == ERROR_IO_PENDING {
                        let handles = [io_event, shutdown_event_usize as isize];
                        let wait =
                            unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                        if wait == WAIT_OBJECT_0 {
                            let mut transferred = 0u32;
                            unsafe {
                                GetOverlappedResult(pipe, &overlapped, &mut transferred, 0) != 0
                            }
                        } else {
                            unsafe {
                                CancelIo(pipe);
                            }
                            break;
                        }
                    } else {
                        false
                    }
                };

                if !ready || shutdown_for_thread.load(Ordering::SeqCst) {
                    break;
                }

                // Read client message up to MAX_IPC_MESSAGE_BYTES + 1 with a short per-read cap.
                let mut payload = Vec::new();
                let mut oversized = false;
                loop {
                    unsafe {
                        ResetEvent(io_event);
                    }
                    let mut read_ov: OVERLAPPED = unsafe { std::mem::zeroed() };
                    read_ov.hEvent = io_event;
                    let mut bytes_read = 0u32;
                    let ok = unsafe {
                        ReadFile(
                            pipe,
                            read_chunk.as_mut_ptr(),
                            read_chunk.len() as u32,
                            &mut bytes_read,
                            &mut read_ov,
                        )
                    };
                    let got = if ok != 0 {
                        Some(bytes_read as usize)
                    } else {
                        let err = unsafe { GetLastError() };
                        if err == ERROR_IO_PENDING {
                            let wait = unsafe { WaitForSingleObject(io_event, 200) };
                            if wait == WAIT_OBJECT_0 {
                                let mut transferred = 0u32;
                                if unsafe {
                                    GetOverlappedResult(pipe, &read_ov, &mut transferred, 0)
                                } != 0
                                {
                                    Some(transferred as usize)
                                } else {
                                    None
                                }
                            } else {
                                unsafe {
                                    CancelIo(pipe);
                                }
                                None
                            }
                        } else if err == ERROR_MORE_DATA {
                            Some(bytes_read as usize)
                        } else {
                            let _ = ERROR_BROKEN_PIPE;
                            None
                        }
                    };

                    match got {
                        Some(0) | None => break,
                        Some(n) => {
                            if payload.len() + n > MAX_IPC_MESSAGE_BYTES {
                                oversized = true;
                                break;
                            }
                            payload.extend_from_slice(&read_chunk[..n]);
                        }
                    }
                }

                unsafe {
                    DisconnectNamedPipe(pipe);
                }

                if !oversized {
                    if let Some(message) = BridgeStatusLineMessage::from_bytes(&payload) {
                        on_message(message);
                    }
                }
            }

            unsafe {
                CloseHandle(io_event);
                CloseHandle(pipe);
            }
        })
        .map_err(|error| format!("IPC 수신 스레드를 시작할 수 없습니다: {error}"))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(StatusLineIpcServer {
            shutdown,
            shutdown_event: shutdown_event_usize,
            handle: Some(handle),
        }),
        Ok(Err(err)) => {
            let _ = handle.join();
            unsafe {
                CloseHandle(shutdown_event);
            }
            Err(err)
        }
        Err(_) => {
            let _ = handle.join();
            unsafe {
                CloseHandle(shutdown_event);
            }
            Err("IPC 수신 스레드 초기화에 실패했습니다.".to_string())
        }
    }
}

#[cfg(unix)]
fn start_unix_socket_server(
    endpoint: String,
    shutdown: Arc<AtomicBool>,
    on_message: IpcMessageHandler,
) -> Result<StatusLineIpcServer, UnixIpcError> {
    use quotapacer_bridge_protocol::{
        prepare_secure_unix_socket_dir, remove_existing_owned_unix_socket,
    };
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::time::Duration;

    let socket_path = Path::new(&endpoint);
    let Some(parent) = socket_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    else {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirNotDirectory,
            detail: format!("IPC 소켓 상위 디렉터리가 비어 있습니다: {endpoint}"),
        });
    };
    prepare_secure_unix_socket_dir(parent)?;
    remove_existing_owned_unix_socket(socket_path)?;

    let listener = UnixListener::bind(socket_path).map_err(|error| UnixIpcError {
        issue: StatusLineIpcIssue::ServerStartFailed,
        detail: format!("IPC 소켓을 열 수 없습니다: {error}"),
    })?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600)).map_err(|error| {
        let _ = remove_existing_owned_unix_socket(socket_path);
        UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirInsecurePermissions,
            detail: format!("IPC 소켓 권한을 0600으로 설정할 수 없습니다: {error}"),
        }
    })?;
    let _ = listener.set_nonblocking(true);

    let shutdown_for_thread = shutdown.clone();
    let endpoint_for_thread = endpoint.clone();
    let handle = thread::Builder::new()
        .name("claude-statusline-ipc".to_string())
        .spawn(move || {
            let mut chunk = vec![0u8; 8192];
            while !shutdown_for_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // On macOS/BSD, accepted sockets inherit O_NONBLOCK from a non-blocking listener.
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                        let mut payload = Vec::new();
                        let mut oversized = false;
                        loop {
                            match stream.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(n) => {
                                    if payload.len() + n > MAX_IPC_MESSAGE_BYTES {
                                        oversized = true;
                                        break;
                                    }
                                    payload.extend_from_slice(&chunk[..n]);
                                }
                                Err(_) => break,
                            }
                        }
                        if !oversized {
                            if let Some(message) = BridgeStatusLineMessage::from_bytes(&payload) {
                                on_message(message);
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
            let _ = remove_existing_owned_unix_socket(Path::new(&endpoint_for_thread));
        })
        .map_err(|error| UnixIpcError {
            issue: StatusLineIpcIssue::ServerStartFailed,
            detail: format!("IPC 수신 스레드를 시작할 수 없습니다: {error}"),
        })?;

    Ok(StatusLineIpcServer {
        shutdown,
        endpoint,
        handle: Some(handle),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use quotapacer_bridge_protocol::{BridgeRateLimitWindow, IPC_SCHEMA_VERSION};
    use std::sync::mpsc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn unique_endpoint(label: &str) -> String {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        #[cfg(windows)]
        {
            format!(
                r"\\.\pipe\QuotaPacer.Test.{label}.{}.{nonce}",
                std::process::id()
            )
        }
        #[cfg(unix)]
        {
            let tag = label.bytes().fold(0u32, |acc, b| {
                acc.wrapping_mul(31).wrapping_add(u32::from(b))
            });
            std::path::PathBuf::from("/tmp")
                .join(format!(
                    "qp-i-{}-{tag:06x}-{:08x}",
                    std::process::id(),
                    (nonce & 0xffff_ffff) as u32
                ))
                .join("s.sock")
                .to_string_lossy()
                .into_owned()
        }
    }

    #[cfg(windows)]
    fn write_raw_client(endpoint: &str, bytes: &[u8]) {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{
            CloseHandle, GetLastError, ERROR_PIPE_BUSY, GENERIC_WRITE, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, WriteFile, OPEN_EXISTING};
        use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

        let wide: Vec<u16> = OsStr::new(endpoint)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let mut handle = INVALID_HANDLE_VALUE;
            for _ in 0..40 {
                handle = CreateFileW(
                    wide.as_ptr(),
                    GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    0,
                );
                if handle != INVALID_HANDLE_VALUE {
                    break;
                }
                if GetLastError() == ERROR_PIPE_BUSY {
                    let _ = WaitNamedPipeW(wide.as_ptr(), 100);
                } else {
                    thread::sleep(Duration::from_millis(10));
                }
            }
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let mut written = 0u32;
            let _ = WriteFile(
                handle,
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut written,
                std::ptr::null_mut(),
            );
            CloseHandle(handle);
        }
    }

    #[cfg(unix)]
    fn write_raw_client(endpoint: &str, bytes: &[u8]) {
        use std::io::Write;
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(endpoint).unwrap();
        let _ = stream.write_all(bytes);
    }

    #[test]
    fn ipc_server_receives_valid_messages_and_drops_oversized_or_malformed() {
        let endpoint = unique_endpoint("valid-and-invalid");
        let (tx, rx) = mpsc::channel();
        let server = StatusLineIpcServer::start(
            endpoint.clone(),
            Arc::new(move |msg| {
                let _ = tx.send(msg);
            }),
        )
        .unwrap();

        // 1. Malformed JSON -> dropped
        write_raw_client(&endpoint, b"{not valid json");
        // 2. Oversized payload -> dropped
        write_raw_client(&endpoint, &vec![b'a'; MAX_IPC_MESSAGE_BYTES + 100]);
        // 3. Invalid schema -> dropped
        write_raw_client(
            &endpoint,
            br#"{"schemaVersion":999,"bridgeVersion":"0.1.0","configDir":"x","observedAt":1}"#,
        );
        // 4. Valid payload -> delivered
        let valid = BridgeStatusLineMessage {
            schema_version: IPC_SCHEMA_VERSION,
            bridge_version: "0.1.0".to_string(),
            config_dir: "C:/Users/test/.claude".to_string(),
            observed_at: 1_764_385_200,
            five_hour: Some(BridgeRateLimitWindow {
                used_percentage: 33.0,
                resets_at: Some(1_764_390_000),
            }),
            seven_day: None,
        };
        write_raw_client(&endpoint, &serde_json::to_vec(&valid).unwrap());

        let received = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(received, valid);
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());

        server.shutdown();
        #[cfg(unix)]
        {
            if let Some(parent) = std::path::Path::new(&endpoint).parent() {
                let _ = std::fs::remove_dir_all(parent);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_server_enforces_directory_and_socket_security_invariants() {
        use std::fs;
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
        use std::path::PathBuf;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = PathBuf::from("/tmp").join(format!(
            "qp-isec-{}-{:x}",
            std::process::id(),
            (nonce & 0xffff_ffff) as u32
        ));
        fs::create_dir_all(&root).unwrap();
        let noop: IpcMessageHandler = Arc::new(|_| {});

        // 1. Owned 0700 directory succeeds.
        let dir_700 = root.join("d700");
        fs::create_dir(&dir_700).unwrap();
        fs::set_permissions(&dir_700, fs::Permissions::from_mode(0o700)).unwrap();
        let server_700 = StatusLineIpcServer::start(
            dir_700.join("s.sock").to_string_lossy().into_owned(),
            noop.clone(),
        )
        .unwrap();
        server_700.shutdown();

        // 2. Owned 0755 directory is tightened to 0700 and succeeds.
        let dir_755 = root.join("d755");
        fs::create_dir(&dir_755).unwrap();
        fs::set_permissions(&dir_755, fs::Permissions::from_mode(0o755)).unwrap();
        let server_755 = StatusLineIpcServer::start(
            dir_755.join("s.sock").to_string_lossy().into_owned(),
            noop.clone(),
        )
        .unwrap();
        assert_eq!(
            fs::symlink_metadata(&dir_755).unwrap().mode() & 0o777,
            0o700
        );
        server_755.shutdown();

        // 3. Symlink directory is rejected.
        let sym_dir = root.join("sym");
        symlink(&dir_700, &sym_dir).unwrap();
        let sym_err = StatusLineIpcServer::start(
            sym_dir.join("s.sock").to_string_lossy().into_owned(),
            noop.clone(),
        )
        .err()
        .expect("symlink dir must fail");
        assert_eq!(sym_err.issue, StatusLineIpcIssue::SocketDirSymlink);

        // 4. 0777 directory is rejected.
        let dir_777 = root.join("d777");
        fs::create_dir(&dir_777).unwrap();
        fs::set_permissions(&dir_777, fs::Permissions::from_mode(0o777)).unwrap();
        let perm_err = StatusLineIpcServer::start(
            dir_777.join("s.sock").to_string_lossy().into_owned(),
            noop.clone(),
        )
        .err()
        .expect("0777 dir must fail");
        assert_eq!(
            perm_err.issue,
            StatusLineIpcIssue::SocketDirInsecurePermissions
        );

        // 5. Regular file at directory path is rejected without modifying it.
        let file_dir = root.join("plain-file");
        fs::write(&file_dir, b"keep").unwrap();
        let file_dir_err = StatusLineIpcServer::start(
            file_dir.join("s.sock").to_string_lossy().into_owned(),
            noop.clone(),
        )
        .err()
        .expect("regular file as dir must fail");
        assert_eq!(
            file_dir_err.issue,
            StatusLineIpcIssue::SocketDirNotDirectory
        );
        assert_eq!(fs::read(&file_dir).unwrap(), b"keep");

        // 6. Regular file at socket path is rejected WITHOUT deleting it.
        let regular_sock = dir_700.join("not-a-socket");
        fs::write(&regular_sock, b"preserve-me").unwrap();
        let sock_err =
            StatusLineIpcServer::start(regular_sock.to_string_lossy().into_owned(), noop)
                .err()
                .expect("regular file at socket path must fail");
        assert_eq!(sock_err.issue, StatusLineIpcIssue::SocketPathNotOwnedSocket);
        assert_eq!(fs::read(&regular_sock).unwrap(), b"preserve-me");

        let _ = fs::remove_dir_all(root);
    }
}
