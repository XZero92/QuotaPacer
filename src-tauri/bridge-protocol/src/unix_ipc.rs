use serde::Serialize;
use std::path::{Path, PathBuf};

/// macOS `sockaddr_un.sun_path` is 104 bytes including the trailing NUL byte.
pub const UNIX_SOCKET_MAX_PATH_BYTES: usize = 103;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StatusLineIpcIssue {
    SocketDirSymlink,
    SocketDirNotDirectory,
    SocketDirWrongOwner,
    SocketDirInsecurePermissions,
    SocketPathNotOwnedSocket,
    ServerStartFailed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnixIpcError {
    pub issue: StatusLineIpcIssue,
    pub detail: String,
}

impl std::fmt::Display for UnixIpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.detail)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirStat {
    pub is_dir: bool,
    pub is_symlink: bool,
    pub uid: u32,
    pub mode: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SocketStat {
    pub is_socket: bool,
    pub is_symlink: bool,
    pub uid: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DirCheckOutcome {
    Ok,
    NeedsTightenTo0700,
}

/// Resolves the Unix domain socket path in order:
/// 1. `$XDG_RUNTIME_DIR/quotapacer/sl.sock`
/// 2. Home-based user-private directory:
///    - Linux: `$XDG_STATE_HOME/quotapacer/sl.sock` or `$HOME/.local/state/quotapacer/sl.sock`
///    - macOS: `$HOME/Library/Application Support/QuotaPacer/sl.sock`
/// 3. `/tmp/qp-<hash>/sl.sock` ONLY when every candidate above is absent or exceeds `sun_path` (103 bytes).
pub fn resolve_unix_ipc_endpoint(
    xdg_runtime_dir: Option<&Path>,
    xdg_state_home: Option<&Path>,
    home: Option<&Path>,
    user: &str,
    is_macos: bool,
) -> String {
    let fits = |path: &Path| path.as_os_str().len() <= UNIX_SOCKET_MAX_PATH_BYTES;

    if let Some(runtime_dir) = xdg_runtime_dir.filter(|p| !p.as_os_str().is_empty()) {
        let candidate = runtime_dir.join("quotapacer").join("sl.sock");
        if fits(&candidate) {
            return candidate.to_string_lossy().into_owned();
        }
    }

    let home_candidate = if is_macos {
        home.filter(|p| !p.as_os_str().is_empty()).map(|dir| {
            dir.join("Library")
                .join("Application Support")
                .join("QuotaPacer")
                .join("sl.sock")
        })
    } else if let Some(state_home) = xdg_state_home.filter(|p| !p.as_os_str().is_empty()) {
        Some(state_home.join("quotapacer").join("sl.sock"))
    } else {
        home.filter(|p| !p.as_os_str().is_empty()).map(|dir| {
            dir.join(".local")
                .join("state")
                .join("quotapacer")
                .join("sl.sock")
        })
    };

    if let Some(candidate) = home_candidate {
        if fits(&candidate) {
            return candidate.to_string_lossy().into_owned();
        }
    }

    let seed = if user.trim().is_empty() { "user" } else { user };
    let hash = crate::fnv1a_64(seed.as_bytes()) as u32;
    PathBuf::from("/tmp")
        .join(format!("qp-{hash:08x}"))
        .join("sl.sock")
        .to_string_lossy()
        .into_owned()
}

/// Validates a socket parent directory for the server (`lstat` metadata).
///
/// Permission policy:
/// - Symlink, non-directory, or different uid -> reject.
/// - Group/other writable (`mode & 0o022 != 0`, e.g. `0777`, `0775`, `0770`) -> reject immediately
///   because another user could have tampered with the directory before we tightened permissions.
/// - Exact `0700` -> accept immediately.
/// - Owned by us, not group/other writable, but broader than `0700` (e.g. `0755` from default umask)
///   -> request `chmod 0o700` followed by strict re-`lstat` (`validate_server_dir_strict_0700`).
pub fn validate_server_dir_stat(
    stat: DirStat,
    expected_uid: u32,
    path_display: &str,
) -> Result<DirCheckOutcome, UnixIpcError> {
    if stat.is_symlink {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirSymlink,
            detail: format!("IPC 소켓 디렉터리가 심볼릭 링크입니다: {path_display}"),
        });
    }
    if !stat.is_dir {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirNotDirectory,
            detail: format!("IPC 소켓 경로의 상위가 디렉터리가 아닙니다: {path_display}"),
        });
    }
    if stat.uid != expected_uid {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirWrongOwner,
            detail: format!(
                "IPC 소켓 디렉터리 소유자(uid={})가 현재 사용자(uid={expected_uid})와 다릅니다: {path_display}",
                stat.uid
            ),
        });
    }
    let perm = stat.mode & 0o777;
    if perm & 0o022 != 0 {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirInsecurePermissions,
            detail: format!(
                "IPC 소켓 디렉터리에 그룹/기타 쓰기 권한({perm:04o})이 있어 사용할 수 없습니다: {path_display}"
            ),
        });
    }
    if perm == 0o700 {
        Ok(DirCheckOutcome::Ok)
    } else {
        Ok(DirCheckOutcome::NeedsTightenTo0700)
    }
}

/// Strictly verifies a socket directory is an owned, non-symlink directory with exact `0700` mode.
pub fn validate_server_dir_strict_0700(
    stat: DirStat,
    expected_uid: u32,
    path_display: &str,
) -> Result<(), UnixIpcError> {
    if stat.is_symlink {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirSymlink,
            detail: format!("IPC 소켓 디렉터리가 심볼릭 링크입니다: {path_display}"),
        });
    }
    if !stat.is_dir {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirNotDirectory,
            detail: format!("IPC 소켓 경로의 상위가 디렉터리가 아닙니다: {path_display}"),
        });
    }
    if stat.uid != expected_uid {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirWrongOwner,
            detail: format!(
                "IPC 소켓 디렉터리 소유자(uid={})가 현재 사용자(uid={expected_uid})와 다릅니다: {path_display}",
                stat.uid
            ),
        });
    }
    let perm = stat.mode & 0o777;
    if perm != 0o700 {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirInsecurePermissions,
            detail: format!("IPC 소켓 디렉터리 권한({perm:04o})이 0700이 아닙니다: {path_display}"),
        });
    }
    Ok(())
}

/// Validates a socket parent directory for the bridge client (read-only check):
/// real directory, not symlink, owned by current user, no group/other write permissions.
pub fn validate_client_dir_stat(
    stat: DirStat,
    expected_uid: u32,
    path_display: &str,
) -> Result<(), UnixIpcError> {
    if stat.is_symlink {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirSymlink,
            detail: format!("IPC 소켓 디렉터리가 심볼릭 링크입니다: {path_display}"),
        });
    }
    if !stat.is_dir {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirNotDirectory,
            detail: format!("IPC 소켓 경로의 상위가 디렉터리가 아닙니다: {path_display}"),
        });
    }
    if stat.uid != expected_uid {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirWrongOwner,
            detail: format!(
                "IPC 소켓 디렉터리 소유자(uid={})가 현재 사용자(uid={expected_uid})와 다릅니다: {path_display}",
                stat.uid
            ),
        });
    }
    let perm = stat.mode & 0o777;
    if perm & 0o022 != 0 {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirInsecurePermissions,
            detail: format!(
                "IPC 소켓 디렉터리에 그룹/기타 쓰기 권한({perm:04o})이 있습니다: {path_display}"
            ),
        });
    }
    Ok(())
}

/// Validates an existing path at the socket location before unlinking or connecting:
/// must be a non-symlink Unix domain socket owned by the current user.
pub fn validate_existing_socket_stat(
    stat: SocketStat,
    expected_uid: u32,
    path_display: &str,
) -> Result<(), UnixIpcError> {
    if stat.is_symlink || !stat.is_socket || stat.uid != expected_uid {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketPathNotOwnedSocket,
            detail: format!(
                "소켓 경로에 현재 사용자 소유의 Unix 소켓이 아닌 항목이 존재합니다: {path_display}"
            ),
        });
    }
    Ok(())
}

#[cfg(unix)]
fn current_euid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and always succeeds.
    unsafe { libc::geteuid() as u32 }
}

#[cfg(unix)]
fn lstat_dir(path: &Path) -> Result<DirStat, UnixIpcError> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path).map_err(|error| UnixIpcError {
        issue: StatusLineIpcIssue::ServerStartFailed,
        detail: format!("IPC 소켓 디렉터리 상태를 확인할 수 없습니다: {error}"),
    })?;
    let file_type = meta.file_type();
    Ok(DirStat {
        is_dir: file_type.is_dir(),
        is_symlink: file_type.is_symlink(),
        uid: meta.uid(),
        mode: meta.mode(),
    })
}

/// Prepares and validates the Unix socket directory for the app's IPC server.
#[cfg(unix)]
pub fn prepare_secure_unix_socket_dir(dir: &Path) -> Result<(), UnixIpcError> {
    use std::fs::{self, DirBuilder};
    use std::io::ErrorKind;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    let display = dir.to_string_lossy().into_owned();
    let expected_uid = current_euid();

    match fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent).map_err(|err| UnixIpcError {
                    issue: StatusLineIpcIssue::ServerStartFailed,
                    detail: format!("IPC 소켓 상위 폴더를 생성할 수 없습니다: {err}"),
                })?;
            }
            match DirBuilder::new().mode(0o700).create(dir) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
                Err(err) => {
                    return Err(UnixIpcError {
                        issue: StatusLineIpcIssue::ServerStartFailed,
                        detail: format!("IPC 소켓 폴더를 생성할 수 없습니다: {err}"),
                    });
                }
            }
        }
        Err(error) => {
            return Err(UnixIpcError {
                issue: StatusLineIpcIssue::ServerStartFailed,
                detail: format!("IPC 소켓 폴더를 확인할 수 없습니다: {error}"),
            });
        }
    }

    let stat = lstat_dir(dir)?;
    match validate_server_dir_stat(stat, expected_uid, &display)? {
        DirCheckOutcome::Ok => Ok(()),
        DirCheckOutcome::NeedsTightenTo0700 => {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|error| {
                UnixIpcError {
                    issue: StatusLineIpcIssue::SocketDirInsecurePermissions,
                    detail: format!(
                        "IPC 소켓 디렉터리 권한을 0700으로 변경할 수 없습니다({display}): {error}"
                    ),
                }
            })?;
            let after = lstat_dir(dir)?;
            validate_server_dir_strict_0700(after, expected_uid, &display)
        }
    }
}

/// Removes an existing entry at `socket_path` ONLY if it is a non-symlink Unix socket owned by
/// the current user. Refuses without deleting if a regular file, directory, symlink, or other
/// user's socket occupies the path.
#[cfg(unix)]
pub fn remove_existing_owned_unix_socket(socket_path: &Path) -> Result<(), UnixIpcError> {
    use std::fs;
    use std::io::ErrorKind;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let display = socket_path.to_string_lossy().into_owned();
    let meta = match fs::symlink_metadata(socket_path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(UnixIpcError {
                issue: StatusLineIpcIssue::ServerStartFailed,
                detail: format!("기존 소켓 경로를 확인할 수 없습니다({display}): {error}"),
            });
        }
    };
    let file_type = meta.file_type();
    let stat = SocketStat {
        is_socket: file_type.is_socket(),
        is_symlink: file_type.is_symlink(),
        uid: meta.uid(),
    };
    validate_existing_socket_stat(stat, current_euid(), &display)?;

    match fs::remove_file(socket_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(UnixIpcError {
            issue: StatusLineIpcIssue::ServerStartFailed,
            detail: format!("기존 소켓 파일을 제거할 수 없습니다({display}): {error}"),
        }),
    }
}

/// Fast client-side verification run by `quotapacer-bridge` before connecting to a Unix socket.
/// Checks that the parent directory is an owned, non-symlink directory without group/other write
/// permissions, and that the socket itself is an owned, non-symlink Unix socket.
#[cfg(unix)]
pub fn verify_unix_socket_client_target(endpoint: &str) -> Result<(), UnixIpcError> {
    use std::fs;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let socket_path = Path::new(endpoint);
    let Some(parent) = socket_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    else {
        return Err(UnixIpcError {
            issue: StatusLineIpcIssue::SocketDirNotDirectory,
            detail: format!("IPC 소켓 상위 디렉터리가 비어 있습니다: {endpoint}"),
        });
    };

    let expected_uid = current_euid();
    let parent_display = parent.to_string_lossy().into_owned();
    let dir_stat = lstat_dir(parent)?;
    validate_client_dir_stat(dir_stat, expected_uid, &parent_display)?;

    let meta = fs::symlink_metadata(socket_path).map_err(|error| UnixIpcError {
        issue: StatusLineIpcIssue::ServerStartFailed,
        detail: format!("IPC 소켓을 확인할 수 없습니다({endpoint}): {error}"),
    })?;
    let file_type = meta.file_type();
    let sock_stat = SocketStat {
        is_socket: file_type.is_socket(),
        is_symlink: file_type.is_symlink(),
        uid: meta.uid(),
    };
    validate_existing_socket_stat(sock_stat, expected_uid, endpoint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_unix_ipc_endpoint_with_xdg_home_tmp_precedence_and_104_byte_limit() {
        // 1. XDG_RUNTIME_DIR wins when short enough.
        let xdg = resolve_unix_ipc_endpoint(
            Some(Path::new("/run/user/1000")),
            Some(Path::new("/home/alice/.state")),
            Some(Path::new("/home/alice")),
            "alice",
            false,
        );
        assert_eq!(
            PathBuf::from(&xdg),
            PathBuf::from("/run/user/1000")
                .join("quotapacer")
                .join("sl.sock")
        );
        assert!(xdg.len() <= UNIX_SOCKET_MAX_PATH_BYTES);

        // 2a. Linux without XDG_RUNTIME_DIR -> XDG_STATE_HOME.
        let linux_state = resolve_unix_ipc_endpoint(
            None,
            Some(Path::new("/home/alice/.state")),
            Some(Path::new("/home/alice")),
            "alice",
            false,
        );
        assert_eq!(
            PathBuf::from(&linux_state),
            PathBuf::from("/home/alice/.state")
                .join("quotapacer")
                .join("sl.sock")
        );

        // 2b. Linux without XDG_RUNTIME_DIR or XDG_STATE_HOME -> ~/.local/state/quotapacer/sl.sock.
        let linux_home =
            resolve_unix_ipc_endpoint(None, None, Some(Path::new("/home/alice")), "alice", false);
        assert_eq!(
            PathBuf::from(&linux_home),
            PathBuf::from("/home/alice")
                .join(".local")
                .join("state")
                .join("quotapacer")
                .join("sl.sock")
        );

        // 2c. macOS without XDG_RUNTIME_DIR -> ~/Library/Application Support/QuotaPacer/sl.sock.
        let macos_home = resolve_unix_ipc_endpoint(
            None,
            Some(Path::new("/Users/alice/.state")),
            Some(Path::new("/Users/alice")),
            "alice",
            true,
        );
        assert_eq!(
            PathBuf::from(&macos_home),
            PathBuf::from("/Users/alice")
                .join("Library")
                .join("Application Support")
                .join("QuotaPacer")
                .join("sl.sock")
        );

        // 3. Overlong XDG_RUNTIME_DIR falls through to home; overlong home falls back to /tmp/qp-<hash>/sl.sock.
        let long_dir = PathBuf::from(format!("/{}", "a".repeat(95)));
        let fell_to_home = resolve_unix_ipc_endpoint(
            Some(&long_dir),
            None,
            Some(Path::new("/home/alice")),
            "alice",
            false,
        );
        assert_eq!(
            PathBuf::from(&fell_to_home),
            PathBuf::from("/home/alice")
                .join(".local")
                .join("state")
                .join("quotapacer")
                .join("sl.sock")
        );

        let fell_to_tmp = resolve_unix_ipc_endpoint(
            Some(&long_dir),
            Some(&long_dir),
            Some(&long_dir),
            "alice",
            true,
        );
        assert!(fell_to_tmp.len() <= UNIX_SOCKET_MAX_PATH_BYTES);
        let normalized_tmp = fell_to_tmp.replace('\\', "/");
        assert!(
            normalized_tmp.starts_with("/tmp/qp-") && normalized_tmp.ends_with("/sl.sock"),
            "unexpected /tmp fallback: {normalized_tmp}"
        );
    }

    #[test]
    fn validates_owner_uid_symlink_file_type_and_permissions_via_injected_metadata() {
        let ok_dir = DirStat {
            is_dir: true,
            is_symlink: false,
            uid: 1000,
            mode: 0o040700,
        };
        assert_eq!(
            validate_server_dir_stat(ok_dir, 1000, "/dir"),
            Ok(DirCheckOutcome::Ok)
        );
        assert_eq!(
            validate_server_dir_strict_0700(ok_dir, 1000, "/dir"),
            Ok(())
        );
        assert_eq!(validate_client_dir_stat(ok_dir, 1000, "/dir"), Ok(()));

        // Different uid must be rejected by server, strict check, and client.
        let other_uid = DirStat {
            uid: 2000,
            ..ok_dir
        };
        assert_eq!(
            validate_server_dir_stat(other_uid, 1000, "/dir")
                .unwrap_err()
                .issue,
            StatusLineIpcIssue::SocketDirWrongOwner
        );
        assert_eq!(
            validate_server_dir_strict_0700(other_uid, 1000, "/dir")
                .unwrap_err()
                .issue,
            StatusLineIpcIssue::SocketDirWrongOwner
        );
        assert_eq!(
            validate_client_dir_stat(other_uid, 1000, "/dir")
                .unwrap_err()
                .issue,
            StatusLineIpcIssue::SocketDirWrongOwner
        );

        // Symlink must be rejected everywhere.
        let symlink_dir = DirStat {
            is_symlink: true,
            ..ok_dir
        };
        assert_eq!(
            validate_server_dir_stat(symlink_dir, 1000, "/dir")
                .unwrap_err()
                .issue,
            StatusLineIpcIssue::SocketDirSymlink
        );
        assert_eq!(
            validate_client_dir_stat(symlink_dir, 1000, "/dir")
                .unwrap_err()
                .issue,
            StatusLineIpcIssue::SocketDirSymlink
        );

        // Regular file must be rejected everywhere.
        let regular_file = DirStat {
            is_dir: false,
            ..ok_dir
        };
        assert_eq!(
            validate_server_dir_stat(regular_file, 1000, "/file")
                .unwrap_err()
                .issue,
            StatusLineIpcIssue::SocketDirNotDirectory
        );
        assert_eq!(
            validate_client_dir_stat(regular_file, 1000, "/file")
                .unwrap_err()
                .issue,
            StatusLineIpcIssue::SocketDirNotDirectory
        );

        // 0777 (group/other writable) must be rejected immediately by both server and client.
        let world_writable = DirStat {
            mode: 0o040777,
            ..ok_dir
        };
        assert_eq!(
            validate_server_dir_stat(world_writable, 1000, "/dir")
                .unwrap_err()
                .issue,
            StatusLineIpcIssue::SocketDirInsecurePermissions
        );
        assert_eq!(
            validate_client_dir_stat(world_writable, 1000, "/dir")
                .unwrap_err()
                .issue,
            StatusLineIpcIssue::SocketDirInsecurePermissions
        );

        // 0755 (owned, non-writable by group/other) requests tighten-to-0700 on server and fails strict 0700 until tightened.
        let mode_0755 = DirStat {
            mode: 0o040755,
            ..ok_dir
        };
        assert_eq!(
            validate_server_dir_stat(mode_0755, 1000, "/dir"),
            Ok(DirCheckOutcome::NeedsTightenTo0700)
        );
        assert_eq!(
            validate_server_dir_strict_0700(mode_0755, 1000, "/dir")
                .unwrap_err()
                .issue,
            StatusLineIpcIssue::SocketDirInsecurePermissions
        );

        // Existing socket checks: wrong uid, symlink, or non-socket must be rejected.
        let ok_sock = SocketStat {
            is_socket: true,
            is_symlink: false,
            uid: 1000,
        };
        assert_eq!(validate_existing_socket_stat(ok_sock, 1000, "/s"), Ok(()));
        assert_eq!(
            validate_existing_socket_stat(
                SocketStat {
                    uid: 2000,
                    ..ok_sock
                },
                1000,
                "/s"
            )
            .unwrap_err()
            .issue,
            StatusLineIpcIssue::SocketPathNotOwnedSocket
        );
        assert_eq!(
            validate_existing_socket_stat(
                SocketStat {
                    is_socket: false,
                    ..ok_sock
                },
                1000,
                "/s"
            )
            .unwrap_err()
            .issue,
            StatusLineIpcIssue::SocketPathNotOwnedSocket
        );
        assert_eq!(
            validate_existing_socket_stat(
                SocketStat {
                    is_symlink: true,
                    ..ok_sock
                },
                1000,
                "/s"
            )
            .unwrap_err()
            .issue,
            StatusLineIpcIssue::SocketPathNotOwnedSocket
        );
    }

    #[cfg(unix)]
    mod unix_fs_tests {
        use super::*;
        use std::fs;
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
        use std::os::unix::net::UnixListener;
        use std::time::{SystemTime, UNIX_EPOCH};

        fn unique_unix_dir(label: &str) -> PathBuf {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = PathBuf::from("/tmp").join(format!(
                "qp-sec-{label}-{}-{:x}",
                std::process::id(),
                (nonce & 0xffff_ffff) as u32
            ));
            fs::create_dir_all(&dir).unwrap();
            dir
        }

        #[test]
        fn owned_0700_dir_succeeds_and_0755_is_tightened_to_0700_while_0777_is_rejected() {
            let root = unique_unix_dir("perms");

            // 1. Owned 0700 dir succeeds.
            let dir_700 = root.join("d700");
            fs::create_dir(&dir_700).unwrap();
            fs::set_permissions(&dir_700, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(prepare_secure_unix_socket_dir(&dir_700).is_ok());

            // 2. Owned 0755 dir is tightened to 0700 and re-verified.
            let dir_755 = root.join("d755");
            fs::create_dir(&dir_755).unwrap();
            fs::set_permissions(&dir_755, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(prepare_secure_unix_socket_dir(&dir_755).is_ok());
            assert_eq!(
                fs::symlink_metadata(&dir_755).unwrap().mode() & 0o777,
                0o700
            );

            // 3. 0777 dir is rejected without modifying its permissions.
            let dir_777 = root.join("d777");
            fs::create_dir(&dir_777).unwrap();
            fs::set_permissions(&dir_777, fs::Permissions::from_mode(0o777)).unwrap();
            let err = prepare_secure_unix_socket_dir(&dir_777).unwrap_err();
            assert_eq!(err.issue, StatusLineIpcIssue::SocketDirInsecurePermissions);

            // 4. Client also rejects 0777 directory.
            let sock_in_777 = dir_777.join("sl.sock");
            let _listener = UnixListener::bind(&sock_in_777).unwrap();
            let client_err =
                verify_unix_socket_client_target(&sock_in_777.to_string_lossy()).unwrap_err();
            assert_eq!(
                client_err.issue,
                StatusLineIpcIssue::SocketDirInsecurePermissions
            );

            let _ = fs::remove_dir_all(root);
        }

        #[test]
        fn rejects_symlink_dir_regular_file_dir_and_non_socket_file_without_deleting() {
            let root = unique_unix_dir("types");

            // 1. Symlink directory -> rejected by both server and client.
            let real_target = root.join("real");
            fs::create_dir(&real_target).unwrap();
            fs::set_permissions(&real_target, fs::Permissions::from_mode(0o700)).unwrap();
            let sym_dir = root.join("sym");
            symlink(&real_target, &sym_dir).unwrap();
            assert_eq!(
                prepare_secure_unix_socket_dir(&sym_dir).unwrap_err().issue,
                StatusLineIpcIssue::SocketDirSymlink
            );
            let sock_via_sym = sym_dir.join("sl.sock");
            let _listener = UnixListener::bind(real_target.join("sl.sock")).unwrap();
            assert_eq!(
                verify_unix_socket_client_target(&sock_via_sym.to_string_lossy())
                    .unwrap_err()
                    .issue,
                StatusLineIpcIssue::SocketDirSymlink
            );

            // 2. Regular file at directory path -> rejected without touching file.
            let file_as_dir = root.join("not-a-dir");
            fs::write(&file_as_dir, b"keep-me").unwrap();
            assert_eq!(
                prepare_secure_unix_socket_dir(&file_as_dir)
                    .unwrap_err()
                    .issue,
                StatusLineIpcIssue::SocketDirNotDirectory
            );
            assert_eq!(fs::read(&file_as_dir).unwrap(), b"keep-me");

            // 3. Regular file at socket path -> refused WITHOUT deleting it.
            let regular_at_sock = real_target.join("regular-not-socket");
            fs::write(&regular_at_sock, b"do-not-delete").unwrap();
            assert_eq!(
                remove_existing_owned_unix_socket(&regular_at_sock)
                    .unwrap_err()
                    .issue,
                StatusLineIpcIssue::SocketPathNotOwnedSocket
            );
            assert_eq!(fs::read(&regular_at_sock).unwrap(), b"do-not-delete");

            // 4. Owned real Unix socket at socket path -> removed cleanly.
            let owned_sock = real_target.join("removable.sock");
            let listener = UnixListener::bind(&owned_sock).unwrap();
            drop(listener);
            assert!(owned_sock.exists());
            assert!(remove_existing_owned_unix_socket(&owned_sock).is_ok());
            assert!(!owned_sock.exists());

            let _ = fs::remove_dir_all(root);
        }
    }
}
