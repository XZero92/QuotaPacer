use chrono::DateTime;
use quotapacer_bridge_protocol::{
    decode_base64url, default_app_config_dir, effective_claude_config_dir, ipc_endpoint,
    restore_all_managed_profiles, BridgeRateLimitWindow, BridgeStatusLineMessage, BRIDGE_VERSION,
    IPC_SCHEMA_VERSION, MAX_IPC_MESSAGE_BYTES,
};
use serde::Deserialize;
use serde_json::Value;
use std::env;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_STDIN_BUFFER_BYTES: usize = 1024 * 1024;
const IPC_CONNECT_TIMEOUT: Duration = Duration::from_millis(50);
const IPC_TOTAL_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShellInvocation {
    Posix(PathBuf),
    PowerShell(PathBuf),
}

impl ShellInvocation {
    pub fn build_command(&self, command_string: &str) -> Command {
        match self {
            Self::Posix(exe) => {
                let mut cmd = Command::new(exe);
                cmd.arg("-c").arg(command_string);
                cmd
            }
            Self::PowerShell(exe) => {
                // Preserve exact native exit codes in Windows PowerShell 5.1, which otherwise
                // collapses any non-zero $LASTEXITCODE to 1 under `-Command`.
                let wrapped = format!(
                    "{command_string}\nif ($null -ne $LASTEXITCODE) {{ exit $LASTEXITCODE }}"
                );
                let mut cmd = Command::new(exe);
                cmd.args(["-NoProfile", "-Command"]).arg(wrapped);
                cmd
            }
        }
    }
}

pub fn run_cli() -> i32 {
    let args: Vec<String> = env::args().skip(1).collect();
    run_with_args(&args)
}

pub fn run_with_args(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("quotapacer-bridge {BRIDGE_VERSION}");
            0
        }
        Some("statusline") => run_statusline_subcommand(&args[1..]),
        _ => 0,
    }
}

fn run_statusline_subcommand(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("--chain") => {
            let Some(encoded) = args.get(1) else {
                return 0;
            };
            let Some(original_bytes) = decode_base64url(encoded) else {
                return 0;
            };
            let Ok(original_command) = String::from_utf8(original_bytes) else {
                return 0;
            };
            run_chain(&original_command)
        }
        Some("--sink") => run_sink(),
        Some("--restore-all") => {
            let state_path = parse_restore_state_path(&args[1..]);
            if let Some(path) = state_path {
                let _ = restore_all_managed_profiles(&path);
            }
            0
        }
        _ => 0,
    }
}

fn parse_restore_state_path(args: &[String]) -> Option<PathBuf> {
    if args.first().map(String::as_str) == Some("--state-path") {
        if let Some(path) = args.get(1).filter(|value| !value.trim().is_empty()) {
            return Some(PathBuf::from(path));
        }
    }
    default_app_config_dir().map(|dir| dir.join("statusline-state.json"))
}

fn read_stdin_bounded() -> (Vec<u8>, bool) {
    let mut stdin = io::stdin().lock();
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        let remaining = MAX_STDIN_BUFFER_BYTES.saturating_sub(buffer.len());
        if remaining == 0 {
            truncated = true;
            break;
        }
        let to_read = remaining.min(chunk.len());
        match stdin.read(&mut chunk[..to_read]) {
            Ok(0) => break,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (buffer, truncated)
}

fn run_sink() -> i32 {
    let (buffer, truncated) = read_stdin_bounded();
    if !truncated {
        if let Some(message) = parse_statusline_payload(&buffer, unix_timestamp()) {
            let _ = send_ipc_message(&ipc_endpoint(), &message);
        }
    }
    0
}

fn run_chain(original_command: &str) -> i32 {
    let (buffer, truncated) = read_stdin_bounded();
    let shell = detect_parent_shell();

    // 1. Spawn the original command immediately so latency is minimal.
    let mut cmd = shell.build_command(original_command);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    #[cfg(unix)]
    install_unix_child_pre_exec(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(_) => return 1,
    };

    // 2. Bind child lifecycle so bridge cancellation kills the child tree as well.
    let _lifecycle_guard = attach_child_lifecycle_guard(&child);

    // 3. Forward buffered stdin bytes verbatim to child on a helper thread.
    let child_stdin = child.stdin.take();
    let forward_bytes = buffer.clone();
    let stdin_writer = thread::spawn(move || {
        if let Some(mut pipe) = child_stdin {
            let _ = pipe.write_all(&forward_bytes);
            if truncated {
                let mut stdin = io::stdin().lock();
                let _ = io::copy(&mut stdin, &mut pipe);
            }
            let _ = pipe.flush();
        }
    });

    // 4. In parallel, parse stdin buffer and send allowed rate_limits fields over IPC.
    let ipc_started = Instant::now();
    let (ipc_done_tx, ipc_done_rx) = mpsc::channel::<()>();
    if !truncated {
        let parse_bytes = buffer;
        let endpoint = ipc_endpoint();
        thread::spawn(move || {
            if let Some(message) = parse_statusline_payload(&parse_bytes, unix_timestamp()) {
                let _ = send_ipc_message(&endpoint, &message);
            }
            let _ = ipc_done_tx.send(());
        });
    } else {
        let _ = ipc_done_tx.send(());
    }

    // 5. Wait for the original command to finish and preserve its exact exit code.
    let exit_code = match child.wait() {
        Ok(status) => status.code().unwrap_or(1),
        Err(_) => 1,
    };
    let _ = stdin_writer.join();

    // Wait at most the remaining slice of our 100ms IPC budget so fast commands do not
    // drop IPC writes while never delaying completion past the 100ms cap.
    let remaining_ipc = IPC_TOTAL_TIMEOUT.saturating_sub(ipc_started.elapsed());
    if !remaining_ipc.is_zero() {
        let _ = ipc_done_rx.recv_timeout(remaining_ipc);
    }

    exit_code
}

#[derive(Deserialize)]
struct RawStatusLineInput {
    rate_limits: Option<RawRateLimits>,
}

#[derive(Deserialize)]
struct RawRateLimits {
    five_hour: Option<RawRateLimitBucket>,
    seven_day: Option<RawRateLimitBucket>,
}

#[derive(Deserialize)]
struct RawRateLimitBucket {
    used_percentage: Option<f64>,
    resets_at: Option<Value>,
}

pub fn parse_statusline_payload(
    stdin_bytes: &[u8],
    observed_at: i64,
) -> Option<BridgeStatusLineMessage> {
    let raw: RawStatusLineInput = serde_json::from_slice(stdin_bytes).ok()?;
    let limits = raw.rate_limits?;
    let five_hour = limits.five_hour.and_then(parse_bucket);
    let seven_day = limits.seven_day.and_then(parse_bucket);
    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }
    let config_dir = effective_claude_config_dir()?
        .to_string_lossy()
        .into_owned();
    let message = BridgeStatusLineMessage {
        schema_version: IPC_SCHEMA_VERSION,
        bridge_version: BRIDGE_VERSION.to_string(),
        config_dir,
        observed_at,
        five_hour,
        seven_day,
    };
    message.validate().then_some(message)
}

fn parse_bucket(raw: RawRateLimitBucket) -> Option<BridgeRateLimitWindow> {
    let used = raw
        .used_percentage
        .filter(|value| value.is_finite())?
        .clamp(0.0, 100.0);
    let resets_at = raw.resets_at.as_ref().and_then(parse_resets_at_value);
    Some(BridgeRateLimitWindow {
        used_percentage: used,
        resets_at,
    })
}

fn parse_resets_at_value(value: &Value) -> Option<i64> {
    if let Some(ts) = value.as_i64() {
        return (ts > 0).then_some(ts);
    }
    if let Some(ts) = value.as_f64().filter(|v| v.is_finite() && *v > 0.0) {
        return Some(ts.round() as i64);
    }
    if let Some(text) = value.as_str() {
        return DateTime::parse_from_rfc3339(text.trim())
            .ok()
            .map(|dt| dt.timestamp())
            .filter(|ts| *ts > 0);
    }
    None
}

fn unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(1)
}

pub fn classify_shell_executable(path: &Path) -> Option<ShellInvocation> {
    let raw = path.to_str()?;
    let file_name = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    match stem {
        "bash" | "sh" | "zsh" | "dash" | "ash" | "ksh" => Some(ShellInvocation::Posix(path.into())),
        "powershell" | "pwsh" => Some(ShellInvocation::PowerShell(path.into())),
        _ => None,
    }
}

pub fn detect_parent_shell() -> ShellInvocation {
    if let Some(detected) = detect_parent_shell_platform() {
        return detected;
    }
    default_platform_shell()
}

fn default_platform_shell() -> ShellInvocation {
    #[cfg(windows)]
    {
        if let Some(git_bash) = locate_windows_git_bash() {
            return ShellInvocation::Posix(git_bash);
        }
        ShellInvocation::PowerShell(PathBuf::from("powershell.exe"))
    }
    #[cfg(not(windows))]
    {
        ShellInvocation::Posix(PathBuf::from("/bin/sh"))
    }
}

#[cfg(windows)]
fn locate_windows_git_bash() -> Option<PathBuf> {
    if let Some(explicit) =
        env::var_os("CLAUDE_CODE_GIT_BASH_PATH").filter(|value| !value.is_empty())
    {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    let candidates = [
        r"C:\Program Files\Git\bin\bash.exe",
        r"C:\Program Files\Git\usr\bin\bash.exe",
        r"C:\Program Files (x86)\Git\bin\bash.exe",
    ];
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

#[cfg(windows)]
fn detect_parent_shell_platform() -> Option<ShellInvocation> {
    use std::collections::HashMap;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: Standard Win32 Toolhelp snapshot enumerating active PIDs and parent PIDs.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot == 0 {
        return None;
    }

    let mut parent_map: HashMap<u32, u32> = HashMap::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `entry.dwSize` is initialized before calling Process32FirstW/NextW.
    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            parent_map.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    // SAFETY: `snapshot` is a valid handle returned by CreateToolhelp32Snapshot.
    unsafe {
        CloseHandle(snapshot);
    }

    let mut current = std::process::id();
    for _ in 0..4 {
        let Some(&ppid) = parent_map.get(&current) else {
            break;
        };
        if ppid == 0 || ppid == current {
            break;
        }
        // SAFETY: Querying process image path with limited information privilege.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, ppid) };
        if handle != 0 {
            let mut buffer = vec![0u16; 1024];
            let mut len = buffer.len() as u32;
            let ok =
                unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) };
            unsafe {
                CloseHandle(handle);
            }
            if ok != 0 && len > 0 {
                let path = PathBuf::from(String::from_utf16_lossy(&buffer[..len as usize]));
                if let Some(shell) = classify_shell_executable(&path) {
                    return Some(shell);
                }
            }
        }
        current = ppid;
    }
    None
}

#[cfg(unix)]
fn detect_parent_shell_platform() -> Option<ShellInvocation> {
    let ppid = unsafe { libc::getppid() };
    if ppid <= 1 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(exe) = std::fs::read_link(format!("/proc/{ppid}/exe")) {
            if let Some(shell) = classify_shell_executable(&exe) {
                return Some(shell);
            }
        }
    }
    let output = Command::new("ps")
        .args(["-o", "comm=", "-p", &ppid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let comm = String::from_utf8(output.stdout).ok()?;
    let trimmed = comm.trim().trim_start_matches('-');
    if trimmed.is_empty() {
        return None;
    }
    let candidate = PathBuf::from(trimmed);
    classify_shell_executable(&candidate)
}

#[cfg(windows)]
struct ChildLifecycleGuard {
    job: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl Drop for ChildLifecycleGuard {
    fn drop(&mut self) {
        if self.job != 0 {
            // SAFETY: Closing our owned Job Object handle; kill-on-close ensures no orphan child survives.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.job);
            }
        }
    }
}

#[cfg(windows)]
fn attach_child_lifecycle_guard(child: &Child) -> Option<ChildLifecycleGuard> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    // SAFETY: Creating an anonymous Job Object with KILL_ON_JOB_CLOSE and assigning the child.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job == 0 {
            return None;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            CloseHandle(job);
            return None;
        }
        let child_handle = child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
        if AssignProcessToJobObject(job, child_handle) == 0 {
            CloseHandle(job);
            return None;
        }
        Some(ChildLifecycleGuard { job })
    }
}

#[cfg(unix)]
static ACTIVE_CHILD_PGID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

#[cfg(unix)]
extern "C" fn forward_cancel_signal(sig: libc::c_int) {
    let pgid = ACTIVE_CHILD_PGID.load(std::sync::atomic::Ordering::SeqCst);
    if pgid > 0 {
        // SAFETY: `kill` is async-signal-safe per POSIX.
        unsafe {
            libc::kill(-pgid, libc::SIGTERM);
        }
    }
    unsafe {
        libc::_exit(128 + sig);
    }
}

#[cfg(unix)]
fn install_unix_child_pre_exec(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setpgid(0, 0)` (and `prctl(PR_SET_PDEATHSIG)` on Linux) are async-signal-safe
    // and isolate the child into its own process group for cancellation propagation.
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            #[cfg(target_os = "linux")]
            {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            }
            Ok(())
        });
    }
}

#[cfg(unix)]
struct ChildLifecycleGuard;

#[cfg(unix)]
impl Drop for ChildLifecycleGuard {
    fn drop(&mut self) {
        ACTIVE_CHILD_PGID.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(unix)]
fn attach_child_lifecycle_guard(child: &Child) -> Option<ChildLifecycleGuard> {
    let pgid = child.id() as libc::c_int;
    ACTIVE_CHILD_PGID.store(pgid, std::sync::atomic::Ordering::SeqCst);
    let handler =
        (forward_cancel_signal as extern "C" fn(libc::c_int)) as *const () as libc::sighandler_t;
    // SAFETY: Installing an async-signal-safe signal handler forwarding termination to `-pgid`.
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGHUP, handler);
    }
    Some(ChildLifecycleGuard)
}

pub fn send_ipc_message(endpoint: &str, message: &BridgeStatusLineMessage) -> bool {
    let Ok(payload) = serde_json::to_vec(message) else {
        return false;
    };
    if payload.len() > MAX_IPC_MESSAGE_BYTES {
        return false;
    }
    send_ipc_bytes(endpoint, &payload)
}

#[cfg(windows)]
fn send_ipc_bytes(endpoint: &str, payload: &[u8]) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_IO_PENDING, ERROR_PIPE_BUSY, GENERIC_WRITE,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows_sys::Win32::System::IO::{CancelIo, GetOverlappedResult, OVERLAPPED};

    let started = Instant::now();
    let connect_deadline = started + IPC_CONNECT_TIMEOUT;
    let total_deadline = started + IPC_TOTAL_TIMEOUT;

    let wide_name: Vec<u16> = OsStr::new(endpoint)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let handle = loop {
        // SAFETY: Opening an existing user-scoped named pipe for overlapped write.
        let handle = unsafe {
            CreateFileW(
                wide_name.as_ptr(),
                GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                0,
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            break handle;
        }
        let err = unsafe { GetLastError() };
        if err != ERROR_PIPE_BUSY {
            // Fast fail (e.g. ERROR_FILE_NOT_FOUND when QuotaPacer is not running): <1ms.
            return false;
        }
        let remaining_ms = connect_deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        if remaining_ms == 0 {
            return false;
        }
        let waited = unsafe { WaitNamedPipeW(wide_name.as_ptr(), remaining_ms) };
        if waited == 0 {
            return false;
        }
    };

    let result = (|| -> bool {
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event == 0 {
            return false;
        }
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event;
        let mut written: u32 = 0;

        let ok = unsafe {
            WriteFile(
                handle,
                payload.as_ptr(),
                payload.len() as u32,
                &mut written,
                &mut overlapped,
            )
        };
        let write_ok = if ok != 0 {
            true
        } else {
            let err = unsafe { GetLastError() };
            if err == ERROR_IO_PENDING {
                let remaining_ms = total_deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u32;
                let wait = unsafe { WaitForSingleObject(event, remaining_ms) };
                if wait == WAIT_OBJECT_0 {
                    unsafe { GetOverlappedResult(handle, &overlapped, &mut written, 0) != 0 }
                } else {
                    // Cancel pending overlapped write and wait for kernel completion before
                    // stack `overlapped` and `event` are released.
                    unsafe {
                        CancelIo(handle);
                        let _ = GetOverlappedResult(handle, &overlapped, &mut written, 1);
                    }
                    false
                }
            } else {
                false
            }
        };
        unsafe {
            CloseHandle(event);
        }
        write_ok && written as usize == payload.len()
    })();

    unsafe {
        CloseHandle(handle);
    }
    result
}

#[cfg(unix)]
fn send_ipc_bytes(endpoint: &str, payload: &[u8]) -> bool {
    use std::os::unix::io::{AsRawFd, FromRawFd};
    use std::os::unix::net::UnixStream;

    // Security check before connecting: parent directory must be owned by current user,
    // non-symlink, and not group/other writable; socket path must be an owned non-symlink socket.
    // Fail-open (returns false) so the original statusLine command is never affected.
    if quotapacer_bridge_protocol::verify_unix_socket_client_target(endpoint).is_err() {
        return false;
    }

    let started = Instant::now();
    let connect_deadline = started + IPC_CONNECT_TIMEOUT;

    let path_bytes = endpoint.as_bytes();
    // SAFETY: Zero-initializing `sockaddr_un` and populating a NUL-terminated path within bounds.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if path_bytes.is_empty() || path_bytes.len() >= addr.sun_path.len() || path_bytes.contains(&0) {
        return false;
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (dst, &src) in addr.sun_path.iter_mut().zip(path_bytes.iter()) {
        *dst = src as libc::c_char;
    }

    // SAFETY: Creating a local Unix domain stream socket; immediately wrapped in `UnixStream` so it always closes on drop.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return false;
    }
    let mut stream = unsafe { UnixStream::from_raw_fd(fd) };
    if stream.set_nonblocking(true).is_err() {
        return false;
    }

    let addr_len = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
    // SAFETY: Non-blocking connect to our bounded, NUL-terminated `sockaddr_un`.
    let connect_res = unsafe {
        libc::connect(
            stream.as_raw_fd(),
            (&addr as *const libc::sockaddr_un).cast::<libc::sockaddr>(),
            addr_len,
        )
    };
    if connect_res != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EINPROGRESS) && err.raw_os_error() != Some(libc::EAGAIN)
        {
            return false;
        }
        loop {
            let remaining_ms = connect_deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(i32::MAX as u128) as libc::c_int;
            if remaining_ms <= 0 {
                return false;
            }
            let mut pfd = libc::pollfd {
                fd: stream.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: Waiting up to `remaining_ms` within `IPC_CONNECT_TIMEOUT` for socket writability.
            let polled = unsafe { libc::poll(&mut pfd, 1, remaining_ms) };
            if polled < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return false;
            }
            if polled == 0 {
                return false;
            }
            let mut so_err: libc::c_int = 0;
            let mut so_len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
            // SAFETY: Reading pending `SO_ERROR` after non-blocking connect completion.
            let opt_res = unsafe {
                libc::getsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_ERROR,
                    (&mut so_err as *mut libc::c_int).cast(),
                    &mut so_len,
                )
            };
            if opt_res != 0 || so_err != 0 {
                return false;
            }
            break;
        }
    }

    if stream.set_nonblocking(false).is_err() {
        return false;
    }
    let remaining = IPC_TOTAL_TIMEOUT.saturating_sub(started.elapsed());
    if remaining.is_zero() {
        return false;
    }
    let _ = stream.set_write_timeout(Some(remaining));
    if stream.write_all(payload).is_err() {
        return false;
    }
    let _ = stream.flush();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use quotapacer_bridge_protocol::{encode_base64url, ManagedProfileRecord, StatusLineStateFile};
    use std::fs;

    #[test]
    fn parses_statusline_rate_limits_with_unix_and_rfc3339_resets() {
        let stdin = br#"{
            "model": {"display_name": "Opus"},
            "rate_limits": {
                "five_hour": {"used_percentage": 42.5, "resets_at": 1764390000},
                "seven_day": {"used_percentage": 18.0, "resets_at": "2026-12-02T21:00:00Z"}
            }
        }"#;
        let msg = parse_statusline_payload(stdin, 1_764_385_200).unwrap();
        assert_eq!(msg.schema_version, IPC_SCHEMA_VERSION);
        assert_eq!(msg.five_hour.as_ref().unwrap().used_percentage, 42.5);
        assert_eq!(
            msg.five_hour.as_ref().unwrap().resets_at,
            Some(1_764_390_000)
        );
        assert_eq!(msg.seven_day.as_ref().unwrap().used_percentage, 18.0);
        assert!(msg.seven_day.as_ref().unwrap().resets_at.is_some());
    }

    #[test]
    fn ignores_malformed_or_missing_rate_limits_without_panicking() {
        assert!(parse_statusline_payload(b"not json", 1_764_385_200).is_none());
        assert!(parse_statusline_payload(b"{}", 1_764_385_200).is_none());
        assert!(
            parse_statusline_payload(br#"{"rate_limits":{"five_hour":null}}"#, 1_764_385_200)
                .is_none()
        );
    }

    #[test]
    fn classifies_posix_and_powershell_executables() {
        assert!(matches!(
            classify_shell_executable(Path::new("/bin/bash")),
            Some(ShellInvocation::Posix(_))
        ));
        assert!(matches!(
            classify_shell_executable(Path::new("/bin/zsh")),
            Some(ShellInvocation::Posix(_))
        ));
        assert!(matches!(
            classify_shell_executable(Path::new(r"C:\Program Files\Git\bin\bash.exe")),
            Some(ShellInvocation::Posix(_))
        ));
        assert!(matches!(
            classify_shell_executable(Path::new(
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
            )),
            Some(ShellInvocation::PowerShell(_))
        ));
        assert!(matches!(
            classify_shell_executable(Path::new("/usr/local/bin/pwsh")),
            Some(ShellInvocation::PowerShell(_))
        ));
        assert!(classify_shell_executable(Path::new("claude.exe")).is_none());
        assert!(classify_shell_executable(Path::new("/usr/local/bin/claude")).is_none());
    }

    #[test]
    fn restore_all_subcommand_restores_chain_and_removes_sink_without_touching_external() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "quota-pacer-bridge-restore-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();

        let bridge = "C:/QuotaPacer/bin/quotapacer-bridge.exe";
        let chain_installed = format!(
            "{bridge} statusline --chain {}",
            encode_base64url(b"node status.js --color")
        );
        let sink_installed = format!("{bridge} statusline --sink");

        let chain_file = dir.join("chain-settings.json");
        fs::write(
            &chain_file,
            format!(
                r#"{{"theme":"dark","statusLine":{{"type":"command","command":"{chain_installed}","padding":2}},"extraKey":1}}"#
            ),
        )
        .unwrap();

        let sink_file = dir.join("sink-settings.json");
        fs::write(
            &sink_file,
            format!(
                r#"{{"theme":"light","statusLine":{{"type":"command","command":"{sink_installed}"}},"other":true}}"#
            ),
        )
        .unwrap();

        let external_file = dir.join("external-settings.json");
        fs::write(
            &external_file,
            r#"{"statusLine":{"type":"command","command":"other-tool-statusline"}}"#,
        )
        .unwrap();

        let mut state = StatusLineStateFile {
            schema_version: 1,
            profiles: Default::default(),
        };
        state.profiles.insert(
            "chain".to_string(),
            ManagedProfileRecord {
                profile_path: chain_file.to_string_lossy().into_owned(),
                config_dir: dir.to_string_lossy().into_owned(),
                original_command: Some("node status.js --color".to_string()),
                installed_command: chain_installed,
                bridge_path: bridge.to_string(),
                bridge_version: "0.1.0".to_string(),
                connected_at: 100,
                last_reconnected_at: None,
                backup_path: None,
                install_edit: None,
            },
        );
        state.profiles.insert(
            "sink".to_string(),
            ManagedProfileRecord {
                profile_path: sink_file.to_string_lossy().into_owned(),
                config_dir: dir.to_string_lossy().into_owned(),
                original_command: None,
                installed_command: sink_installed,
                bridge_path: bridge.to_string(),
                bridge_version: "0.1.0".to_string(),
                connected_at: 100,
                last_reconnected_at: None,
                backup_path: None,
                install_edit: None,
            },
        );
        state.profiles.insert(
            "external".to_string(),
            ManagedProfileRecord {
                profile_path: external_file.to_string_lossy().into_owned(),
                config_dir: dir.to_string_lossy().into_owned(),
                original_command: Some("old-cmd".to_string()),
                installed_command: format!("{bridge} statusline --sink"),
                bridge_path: bridge.to_string(),
                bridge_version: "0.1.0".to_string(),
                connected_at: 100,
                last_reconnected_at: None,
                backup_path: None,
                install_edit: None,
            },
        );

        let state_path = dir.join("statusline-state.json");
        quotapacer_bridge_protocol::save_state_file(&state_path, &state).unwrap();

        let args = vec![
            "statusline".to_string(),
            "--restore-all".to_string(),
            "--state-path".to_string(),
            state_path.to_string_lossy().into_owned(),
        ];
        assert_eq!(run_with_args(&args), 0);

        let chain_after: Value =
            serde_json::from_str(&fs::read_to_string(&chain_file).unwrap()).unwrap();
        assert_eq!(
            chain_after["statusLine"]["command"],
            "node status.js --color"
        );
        assert_eq!(chain_after["statusLine"]["padding"], 2);
        let chain_keys: Vec<&String> = chain_after.as_object().unwrap().keys().collect();
        assert_eq!(chain_keys, vec!["theme", "statusLine", "extraKey"]);

        let sink_after: Value =
            serde_json::from_str(&fs::read_to_string(&sink_file).unwrap()).unwrap();
        assert!(sink_after.get("statusLine").is_none());
        let sink_keys: Vec<&String> = sink_after.as_object().unwrap().keys().collect();
        assert_eq!(sink_keys, vec!["theme", "other"]);

        let external_after: Value =
            serde_json::from_str(&fs::read_to_string(&external_file).unwrap()).unwrap();
        assert_eq!(
            external_after["statusLine"]["command"],
            "other-tool-statusline"
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chain_preserves_complex_shell_syntax_multiline_stdout_and_exit_code() {
        let bridge_exe = locate_built_bridge_exe();
        let original =
            r#"FOO="bar baz" && printf "L1:%s\nL2:%s\n" "$FOO" "ok" | tr a-z A-Z && exit 42"#;
        let encoded = encode_base64url(original.as_bytes());
        let missing_ipc = format!(
            "quotapacer-missing-ipc-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );

        let mut cmd = {
            #[cfg(windows)]
            {
                if let Some(git_bash) = locate_windows_git_bash() {
                    let bridge_cmd =
                        quotapacer_bridge_protocol::format_bridge_path_for_command(&bridge_exe)
                            .unwrap();
                    let full = format!("{bridge_cmd} statusline --chain {encoded}");
                    let mut bash = Command::new(git_bash);
                    bash.args(["-c", &full]);
                    bash
                } else {
                    let mut direct = Command::new(&bridge_exe);
                    direct.args(["statusline", "--chain", &encoded]);
                    direct
                }
            }
            #[cfg(not(windows))]
            {
                let mut direct = Command::new(&bridge_exe);
                direct.args(["statusline", "--chain", &encoded]);
                direct
            }
        };

        let mut child = cmd
            .env("QUOTAPACER_IPC_ENDPOINT", missing_ipc)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(br#"{"rate_limits":{"five_hour":{"used_percentage":12.0}}}"#)
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(42));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "L1:BAR BAZ\nL2:OK\n"
        );
    }

    #[test]
    fn killing_bridge_terminates_child_process() {
        let bridge_exe = locate_built_bridge_exe();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "quota-pacer-bridge-cancel-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("child.pid");
        let sleeper_js = dir.join("sleeper.js");
        fs::write(
            &sleeper_js,
            format!(
                "const fs = require('fs'); fs.writeFileSync({}, String(process.pid)); setTimeout(() => process.exit(0), 30000);",
                serde_json::to_string(&pid_file.to_string_lossy()).unwrap()
            ),
        )
        .unwrap();
        let original = format!(
            "node \"{}\"",
            sleeper_js.to_string_lossy().replace('\\', "/")
        );
        let encoded = encode_base64url(original.as_bytes());

        let mut bridge = Command::new(&bridge_exe)
            .args(["statusline", "--chain", &encoded])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        bridge.stdin.take().unwrap().write_all(b"{}").unwrap();

        let mut child_pid = None;
        for _ in 0..80 {
            if let Ok(text) = fs::read_to_string(&pid_file) {
                if let Ok(pid) = text.trim().parse::<u32>() {
                    child_pid = Some(pid);
                    break;
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        let pid = child_pid.expect("child sleeper never wrote its PID");
        assert!(is_pid_running(pid));

        #[cfg(windows)]
        {
            let _ = bridge.kill();
        }
        #[cfg(unix)]
        {
            // On Unix, `Child::kill()` sends uncatchable SIGKILL; real cancellation uses SIGTERM,
            // which the bridge catches and propagates to the child process group (`-pgid`).
            unsafe {
                libc::kill(bridge.id() as libc::pid_t, libc::SIGTERM);
            }
        }
        let _ = bridge.wait();
        for _ in 0..40 {
            if !is_pid_running(pid) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !is_pid_running(pid),
            "child process {pid} survived bridge cancellation"
        );
        let _ = fs::remove_dir_all(dir);
    }

    fn locate_built_bridge_exe() -> PathBuf {
        let current = env::current_exe().unwrap();
        let deps_dir = current.parent().unwrap();
        let profile_dir = deps_dir.parent().unwrap();
        let exe_name = if cfg!(windows) {
            "quotapacer-bridge.exe"
        } else {
            "quotapacer-bridge"
        };
        let candidate = profile_dir.join(exe_name);
        if candidate.is_file() {
            return candidate;
        }
        let manifest_binaries = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("binaries");
        if let Ok(entries) = fs::read_dir(manifest_binaries) {
            for entry in entries.filter_map(Result::ok) {
                if entry.path().is_file() {
                    return entry.path();
                }
            }
        }
        panic!(
            "built quotapacer-bridge binary not found near {}",
            profile_dir.display()
        );
    }

    fn is_pid_running(pid: u32) -> bool {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
            use windows_sys::Win32::System::Threading::{
                GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            };
            unsafe {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if handle == 0 {
                    return false;
                }
                let mut code = 0u32;
                let ok = GetExitCodeProcess(handle, &mut code);
                CloseHandle(handle);
                ok != 0 && code == STILL_ACTIVE as u32
            }
        }
        #[cfg(unix)]
        {
            unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
        }
    }

    #[cfg(unix)]
    #[test]
    fn bridge_refuses_to_connect_to_symlink_or_world_writable_socket_directory_and_succeeds_in_0700(
    ) {
        use std::os::unix::fs::{symlink, PermissionsExt};
        use std::os::unix::net::UnixListener;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = PathBuf::from("/tmp").join(format!(
            "qp-bsec-{}-{:x}",
            std::process::id(),
            (nonce & 0xffff_ffff) as u32
        ));
        fs::create_dir_all(&root).unwrap();

        let sample_msg = BridgeStatusLineMessage {
            schema_version: IPC_SCHEMA_VERSION,
            bridge_version: BRIDGE_VERSION.to_string(),
            config_dir: "/tmp/claude".to_string(),
            observed_at: 1_764_385_200,
            five_hour: Some(BridgeRateLimitWindow {
                used_percentage: 25.0,
                resets_at: Some(1_764_390_000),
            }),
            seven_day: None,
        };

        // 1. Owned 0700 directory succeeds.
        let dir_700 = root.join("d700");
        fs::create_dir(&dir_700).unwrap();
        fs::set_permissions(&dir_700, fs::Permissions::from_mode(0o700)).unwrap();
        let sock_700 = dir_700.join("sl.sock");
        let listener_700 = UnixListener::bind(&sock_700).unwrap();
        let server_thread = thread::spawn(move || {
            let (mut stream, _) = listener_700.accept().unwrap();
            let mut buf = Vec::new();
            let _ = stream.read_to_end(&mut buf);
            buf
        });
        assert!(send_ipc_message(&sock_700.to_string_lossy(), &sample_msg));
        let received = server_thread.join().unwrap();
        assert_eq!(
            BridgeStatusLineMessage::from_bytes(&received),
            Some(sample_msg.clone())
        );

        // 2. Symlink directory pointing to 0700 directory is refused.
        let sym_dir = root.join("sym");
        symlink(&dir_700, &sym_dir).unwrap();
        let sock_via_sym = sym_dir.join("sl.sock");
        let _listener_sym_target = UnixListener::bind(dir_700.join("sl2.sock")).unwrap();
        assert!(!send_ipc_message(
            &sym_dir.join("sl2.sock").to_string_lossy(),
            &sample_msg
        ));
        assert!(!send_ipc_message(
            &sock_via_sym.to_string_lossy(),
            &sample_msg
        ));

        // 3. 0777 directory is refused.
        let dir_777 = root.join("d777");
        fs::create_dir(&dir_777).unwrap();
        fs::set_permissions(&dir_777, fs::Permissions::from_mode(0o777)).unwrap();
        let sock_777 = dir_777.join("sl.sock");
        let _listener_777 = UnixListener::bind(&sock_777).unwrap();
        assert!(!send_ipc_message(&sock_777.to_string_lossy(), &sample_msg));

        let _ = fs::remove_dir_all(root);
    }
}
