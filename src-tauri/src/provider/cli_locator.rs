use crate::usage::UsageIssueCode;
use std::env;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    command
        .arg(binary_name)
        .output()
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
    Command::new(shell)
        .args(["-lc", lookup.as_str()])
        .output()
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
}
