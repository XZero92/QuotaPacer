use crate::usage::UsageIssueCode;
use std::env;
use std::io;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::thread;
use std::time::Duration;

/// Bounded backoff for transient Linux `ETXTBSY` (`ExecutableFileBusy`) errors when an
/// executable script was just written while another thread forks a child process.
/// 10 retries, 500ms total cap.
const ETXTBSY_RETRY_DELAYS_MS: &[u64] = &[5, 10, 20, 40, 50, 50, 75, 75, 75, 100];

fn retry_on_executable_busy_with<T, F, S>(mut op: F, mut sleep_fn: S) -> io::Result<T>
where
    F: FnMut() -> io::Result<T>,
    S: FnMut(Duration),
{
    for &delay_ms in ETXTBSY_RETRY_DELAYS_MS {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {
                sleep_fn(Duration::from_millis(delay_ms));
            }
            Err(error) => return Err(error),
        }
    }
    op()
}

fn log_command_exec_error(context: &str, error: &io::Error) {
    eprintln!(
        "[QuotaPacer] {context} process execution failed (kind={:?}, os_code={:?})",
        error.kind(),
        error.raw_os_error()
    );
}

pub fn spawn_command(command: &mut Command, context: &str) -> io::Result<Child> {
    let result = retry_on_executable_busy_with(|| command.spawn(), thread::sleep);
    if let Err(ref error) = result {
        log_command_exec_error(context, error);
    }
    result
}

pub fn output_command(command: &mut Command, context: &str) -> io::Result<Output> {
    let result = retry_on_executable_busy_with(|| command.output(), thread::sleep);
    if let Err(ref error) = result {
        log_command_exec_error(context, error);
    }
    result
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CliLocatorError {
    pub issue_code: UsageIssueCode,
    pub message: String,
}

pub struct CliLocatorSpec<'a> {
    pub display_name: &'a str,
    pub binary_name: &'a str,
    pub env_var: &'a str,
    pub default_paths: &'a [PathBuf],
}

pub fn resolve_executable(
    spec: &CliLocatorSpec<'_>,
    explicit_path: Option<&Path>,
) -> Result<PathBuf, CliLocatorError> {
    if let Some(path) = explicit_path {
        return validate_candidate(spec.display_name, path.to_path_buf());
    }
    if let Some(path) = env::var_os(spec.env_var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return validate_candidate(spec.display_name, path);
    }

    if let Ok(paths) = which::which_all(spec.binary_name) {
        let mut candidates = paths.collect::<Vec<_>>();
        candidates.sort_by_key(|path| executable_rank(path));
        if let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
            return Ok(path);
        }
    }

    if let Some(path) = platform_locator(spec.binary_name) {
        return validate_candidate(spec.display_name, path);
    }

    if let Some(path) = spec.default_paths.iter().find(|path| path.is_file()) {
        return Ok(path.clone());
    }

    Err(CliLocatorError {
        issue_code: UsageIssueCode::CliNotFound,
        message: format!(
            "{}를 찾을 수 없습니다. CLI를 설치하거나 실행 파일 경로를 선택해 주세요.",
            spec.display_name
        ),
    })
}

fn validate_candidate(display_name: &str, path: PathBuf) -> Result<PathBuf, CliLocatorError> {
    if path.is_file() {
        Ok(path)
    } else {
        Err(CliLocatorError {
            issue_code: UsageIssueCode::CliExecutableNotFound,
            message: format!(
                "{display_name} 실행 파일이 존재하지 않습니다: {}",
                path.display()
            ),
        })
    }
}

pub fn executable_rank(path: &Path) -> u8 {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .as_deref()
    {
        // npm의 extensionless POSIX shim이나 접근이 제한된 WindowsApps alias보다
        // Windows에서 직접 실행 가능한 cmd/bat 래퍼를 먼저 선택한다.
        Some("cmd" | "bat") => 0,
        Some("exe") => 1,
        None => 2,
        Some("ps1") => 3,
        _ => 4,
    }
}

#[cfg(windows)]
fn platform_locator(binary_name: &str) -> Option<PathBuf> {
    let mut command = Command::new("where.exe");
    hide_console_window(&mut command);
    command.arg(binary_name);
    output_command(&mut command, "cli_locator where.exe")
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|output| {
            let mut paths = output
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(PathBuf::from)
                .collect::<Vec<_>>();
            paths.sort_by_key(|path| executable_rank(path));
            paths.into_iter().find(|path| path.is_file())
        })
}

#[cfg(not(windows))]
fn platform_locator(binary_name: &str) -> Option<PathBuf> {
    let shell = env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
    let lookup = format!("command -v {binary_name}");
    let mut command = Command::new(shell);
    command.args(["-lc", lookup.as_str()]);
    output_command(&mut command, "cli_locator shell lookup")
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|output| PathBuf::from(output.trim()))
        .filter(|path| path.is_file())
}

pub fn build_command(executable: &Path, arguments: &[&str]) -> Command {
    #[cfg(windows)]
    {
        let extension = executable
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if extension == "cmd" || extension == "bat" {
            let mut command = Command::new("cmd.exe");
            command.args(["/D", "/S", "/C"]);
            command.arg(executable);
            command.args(arguments);
            hide_console_window(&mut command);
            return command;
        }
        if extension == "ps1" {
            let mut command = Command::new("powershell.exe");
            command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]);
            command.arg(executable);
            command.args(arguments);
            hide_console_window(&mut command);
            return command;
        }
    }

    let mut command = Command::new(executable);
    command.args(arguments);
    hide_console_window(&mut command);
    command
}

fn hide_console_window(command: &mut Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn windows_cmd_wrapper_is_preferred_over_extensionless_shims() {
        assert!(executable_rank(Path::new("codex.cmd")) < executable_rank(Path::new("codex")));
        assert!(executable_rank(Path::new("codex.cmd")) < executable_rank(Path::new("codex.ps1")));
    }

    #[test]
    fn default_paths_are_checked_as_final_fallback() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "quota-pacer-cli-locator-{}-{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&dir).unwrap();
        let fallback_bin = dir.join("fake-fallback-cli.exe");
        fs::write(&fallback_bin, b"stub").unwrap();
        let missing_bin = dir.join("does-not-exist.exe");

        let defaults = vec![missing_bin, fallback_bin.clone()];
        let spec = CliLocatorSpec {
            display_name: "Fake CLI",
            binary_name: "quotapacer-nonexistent-binary-for-test",
            env_var: "QUOTAPACER_NONEXISTENT_CLI_PATH_FOR_TEST",
            default_paths: &defaults,
        };

        let resolved = resolve_executable(&spec, None).unwrap();
        assert_eq!(resolved, fallback_bin);

        let missing_explicit = dir.join("missing-explicit.exe");
        let error = resolve_executable(&spec, Some(&missing_explicit)).unwrap_err();
        assert_eq!(error.issue_code, UsageIssueCode::CliExecutableNotFound);
        assert!(error.message.contains("존재하지 않습니다"));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn retries_only_executable_file_busy_up_to_cap_and_returns_other_errors_immediately() {
        let mut attempts = 0usize;
        let mut slept = Vec::new();
        let value = retry_on_executable_busy_with(
            || {
                attempts += 1;
                if attempts <= 3 {
                    Err(io::Error::new(
                        io::ErrorKind::ExecutableFileBusy,
                        "text file busy",
                    ))
                } else {
                    Ok("recovered")
                }
            },
            |delay| slept.push(delay),
        )
        .unwrap();
        assert_eq!(value, "recovered");
        assert_eq!(attempts, 4);
        assert_eq!(
            slept,
            ETXTBSY_RETRY_DELAYS_MS[..3]
                .iter()
                .map(|&ms| Duration::from_millis(ms))
                .collect::<Vec<_>>()
        );

        let mut non_busy_attempts = 0usize;
        let mut non_busy_slept = Vec::new();
        let non_busy_err = retry_on_executable_busy_with(
            || -> io::Result<()> {
                non_busy_attempts += 1;
                Err(io::Error::new(io::ErrorKind::NotFound, "missing binary"))
            },
            |delay| non_busy_slept.push(delay),
        )
        .unwrap_err();
        assert_eq!(non_busy_err.kind(), io::ErrorKind::NotFound);
        assert_eq!(non_busy_attempts, 1);
        assert!(non_busy_slept.is_empty());

        let mut exhausted_attempts = 0usize;
        let mut exhausted_slept = Vec::new();
        let exhausted_err = retry_on_executable_busy_with(
            || -> io::Result<()> {
                exhausted_attempts += 1;
                Err(io::Error::new(
                    io::ErrorKind::ExecutableFileBusy,
                    "still busy",
                ))
            },
            |delay| exhausted_slept.push(delay),
        )
        .unwrap_err();
        assert_eq!(exhausted_err.kind(), io::ErrorKind::ExecutableFileBusy);
        assert_eq!(exhausted_attempts, ETXTBSY_RETRY_DELAYS_MS.len() + 1);
        assert_eq!(exhausted_slept.len(), ETXTBSY_RETRY_DELAYS_MS.len());
        let total_wait: Duration = exhausted_slept.into_iter().sum();
        assert_eq!(total_wait, Duration::from_millis(500));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn retries_real_linux_etxtbsy_until_writer_fd_closes() {
        use std::fs::OpenOptions;
        use std::os::unix::fs::PermissionsExt;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "quota-pacer-etxtbsy-{}-{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-busy-cli.sh");
        fs::write(&script, "#!/bin/sh\necho etxtbsy-ok\n").unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();

        let writer = OpenOptions::new().write(true).open(&script).unwrap();
        let immediate_error = build_command(&script, &[])
            .output()
            .expect_err("exec while writer fd is open must fail with ETXTBSY on Linux");
        assert_eq!(immediate_error.kind(), io::ErrorKind::ExecutableFileBusy);

        let releaser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(60));
            drop(writer);
        });

        let mut command = build_command(&script, &[]);
        let output = output_command(&mut command, "linux etxtbsy test")
            .expect("output_command should recover after writer fd closes");
        releaser.join().unwrap();

        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "etxtbsy-ok");

        let _ = fs::remove_dir_all(dir);
    }
}
