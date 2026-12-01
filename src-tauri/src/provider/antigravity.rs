use crate::provider::cli_locator::{
    build_command, output_command, resolve_executable, spawn_command, CliLocatorSpec,
};
use crate::provider::{
    CliInfo, ProviderAdapter, ProviderCommand, ProviderFailure, ProviderRunContext,
    ProviderUpdateKind,
};
use crate::usage::{
    compare_windows, namespaced_window_id, unix_timestamp, ConnectionState, Freshness, ProviderId,
    ScopeKind, UsageIssueCode, UsageWindow, UsageWindowRole,
};
use chrono::DateTime;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MIN_SUPPORTED_VERSION: (u64, u64, u64) = (1, 1, 11);
const POLL_INTERVAL: Duration = Duration::from_secs(120);
const POLL_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_WAIT_STEP: Duration = Duration::from_millis(25);
const BASE_RETRY_SECONDS: u64 = 15;
const MAX_RETRY_SECONDS: u64 = 15 * 60;
const USAGE_ARGV: [&str; 4] = ["-p", "/usage", "--output-format", "json"];

#[derive(Clone, Debug)]
pub struct AntigravityAdapter {
    working_dir: PathBuf,
    poll_timeout: Duration,
}

impl AntigravityAdapter {
    pub fn new(working_dir: PathBuf) -> Self {
        Self {
            working_dir,
            poll_timeout: POLL_TIMEOUT,
        }
    }

    #[cfg(test)]
    fn with_timeout(working_dir: PathBuf, poll_timeout: Duration) -> Self {
        Self {
            working_dir,
            poll_timeout,
        }
    }
}

impl ProviderAdapter for AntigravityAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::Antigravity
    }

    fn resolve_executable(&self, explicit: Option<&Path>) -> Result<PathBuf, ProviderFailure> {
        let defaults = default_install_paths();
        let spec = CliLocatorSpec {
            display_name: "Antigravity CLI",
            binary_name: "agy",
            env_var: "AGY_CLI_PATH",
            default_paths: &defaults,
        };
        resolve_executable(&spec, explicit).map_err(|error| ProviderFailure {
            connection: ConnectionState::CliMissing,
            issue_code: error.issue_code,
            message: error.message,
        })
    }

    fn inspect_cli(&self, explicit: Option<PathBuf>) -> Result<CliInfo, String> {
        let executable = self
            .resolve_executable(explicit.as_deref())
            .map_err(|failure| failure.message)?;
        validate_compatible_cli(&executable, &self.working_dir)
    }

    fn run(&self, mut ctx: ProviderRunContext) {
        let mut validated_executable: Option<PathBuf> = None;
        let mut halted = false;
        let mut backoff = ExponentialJitterBackoff::default();
        let mut next_action = Instant::now();

        loop {
            if halted {
                match ctx.commands.recv() {
                    Ok(ProviderCommand::Refresh) => {
                        halted = false;
                        validated_executable = None;
                        backoff.reset();
                        next_action = Instant::now();
                    }
                    Ok(ProviderCommand::Shutdown) | Err(_) => return,
                }
                continue;
            }

            if Instant::now() >= next_action {
                let executable = if let Some(path) = validated_executable.as_ref() {
                    path.clone()
                } else {
                    if !ctx.emit(ProviderUpdateKind::Connecting) {
                        return;
                    }
                    let resolved = match self.resolve_executable(ctx.executable_path.as_deref()) {
                        Ok(path) => path,
                        Err(failure) => {
                            if !ctx.emit(ProviderUpdateKind::Failure(failure)) {
                                return;
                            }
                            next_action = Instant::now() + backoff.next_delay();
                            continue;
                        }
                    };
                    if let Err(message) = validate_compatible_cli(&resolved, &self.working_dir) {
                        if !ctx.emit(ProviderUpdateKind::Failure(ProviderFailure {
                            connection: ConnectionState::CliUnsupported,
                            issue_code: UsageIssueCode::CliUnsupportedVersion,
                            message,
                        })) {
                            return;
                        }
                        halted = true;
                        continue;
                    }
                    validated_executable = Some(resolved.clone());
                    resolved
                };

                match poll_usage(
                    &executable,
                    &self.working_dir,
                    self.poll_timeout,
                    &ctx.commands,
                ) {
                    Ok(snapshot) => {
                        if !ctx.emit(snapshot.into_update()) {
                            return;
                        }
                        backoff.reset();
                        next_action = Instant::now() + POLL_INTERVAL;
                    }
                    Err(PollError::HaltUnsupported(failure)) => {
                        if !ctx.emit(ProviderUpdateKind::Failure(failure)) {
                            return;
                        }
                        validated_executable = None;
                        halted = true;
                    }
                    Err(PollError::Failure(failure)) => {
                        if !ctx.emit(ProviderUpdateKind::Failure(failure)) {
                            return;
                        }
                        validated_executable = None;
                        next_action = Instant::now() + backoff.next_delay();
                    }
                    Err(PollError::Shutdown) => return,
                }
            }

            let wait = next_action
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(200));
            match ctx.commands.recv_timeout(wait) {
                Ok(ProviderCommand::Refresh) => next_action = Instant::now(),
                Ok(ProviderCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

#[derive(Debug, Default)]
struct ExponentialJitterBackoff {
    attempt: u32,
}

impl ExponentialJitterBackoff {
    fn next_delay(&mut self) -> Duration {
        let exponent = self.attempt.min(10);
        let base_secs = BASE_RETRY_SECONDS
            .saturating_mul(1_u64 << exponent)
            .min(MAX_RETRY_SECONDS);
        self.attempt = self.attempt.saturating_add(1);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos();
        // 0~20% 양의 지터를 더하되 상한 15분을 넘기지 않는다.
        let jitter_millis =
            ((u128::from(base_secs) * 200 * u128::from(nanos % 1000)) / 1000) as u64;
        let total_millis = base_secs
            .saturating_mul(1000)
            .saturating_add(jitter_millis)
            .min(MAX_RETRY_SECONDS * 1000);
        Duration::from_millis(total_millis)
    }

    fn reset(&mut self) {
        self.attempt = 0;
    }
}

struct AntigravitySnapshot {
    windows: Vec<UsageWindow>,
    featured_window_id: Option<String>,
    observed_at: i64,
}

impl AntigravitySnapshot {
    fn into_update(self) -> ProviderUpdateKind {
        ProviderUpdateKind::Snapshot {
            windows: self.windows,
            fallback_active: false,
            extra_usage: None,
            featured_window_id: self.featured_window_id,
            observed_at: self.observed_at,
            warning_code: None,
            warning: None,
        }
    }
}

#[derive(Debug)]
enum PollError {
    Failure(ProviderFailure),
    HaltUnsupported(ProviderFailure),
    Shutdown,
}

enum CommandOutcome {
    Exited { status: ExitStatus, stdout: Vec<u8> },
    TimedOut,
    Shutdown,
}

fn default_install_paths() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(|dir| vec![PathBuf::from(dir).join("agy").join("bin").join("agy.exe")])
            .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

fn effective_working_dir(preferred: &Path) -> PathBuf {
    if !preferred.as_os_str().is_empty() && fs::create_dir_all(preferred).is_ok() {
        preferred.to_path_buf()
    } else {
        env::temp_dir()
    }
}

fn build_agy_command(executable: &Path, arguments: &[&str]) -> Command {
    let mut command = build_command(executable, arguments);
    command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    command
}

fn validate_cli(executable: &Path, working_dir: &Path) -> Result<CliInfo, String> {
    let mut command = build_agy_command(executable, &["--version"]);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .current_dir(effective_working_dir(working_dir));
    let output = output_command(&mut command, "antigravity --version")
        .map_err(|_| "Antigravity CLI를 실행할 수 없습니다.".to_string())?;
    if !output.status.success() {
        return Err("Antigravity CLI 버전을 확인할 수 없습니다.".to_string());
    }
    let version_text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let parsed = parse_semver(&version_text);
    let supported = parsed
        .map(|version| version >= MIN_SUPPORTED_VERSION)
        .unwrap_or(false);

    Ok(CliInfo {
        path: executable.to_string_lossy().into_owned(),
        version: version_text,
        meets_recommended_version: supported,
        app_server_supported: false,
    })
}

fn validate_compatible_cli(executable: &Path, working_dir: &Path) -> Result<CliInfo, String> {
    let cli = validate_cli(executable, working_dir)?;
    if !cli.meets_recommended_version {
        return Err(
            "Antigravity CLI 1.1.11 이상이 필요합니다. 구버전에서는 /usage 자동 조회를 실행하지 않습니다."
                .to_string(),
        );
    }
    Ok(cli)
}

pub fn parse_semver(value: &str) -> Option<(u64, u64, u64)> {
    for raw_token in value.split_whitespace() {
        let token = raw_token.trim_start_matches(['v', 'V']);
        let core = token.split(['-', '+']).next().unwrap_or(token);
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok();
        let minor = parts.next().and_then(|part| part.parse::<u64>().ok());
        let patch = parts.next().and_then(|part| part.parse::<u64>().ok());
        if let (Some(major), Some(minor), Some(patch)) = (major, minor, patch) {
            return Some((major, minor, patch));
        }
    }
    None
}

fn poll_usage(
    executable: &Path,
    working_dir: &Path,
    timeout: Duration,
    commands: &Receiver<ProviderCommand>,
) -> Result<AntigravitySnapshot, PollError> {
    let outcome = run_usage_command(executable, working_dir, timeout, commands).map_err(|_| {
        PollError::Failure(ProviderFailure {
            connection: ConnectionState::Error,
            issue_code: UsageIssueCode::QueryFailed,
            message: "Antigravity CLI를 실행할 수 없습니다.".to_string(),
        })
    })?;

    match outcome {
        CommandOutcome::Shutdown => Err(PollError::Shutdown),
        CommandOutcome::TimedOut => Err(PollError::Failure(ProviderFailure {
            connection: ConnectionState::Error,
            issue_code: UsageIssueCode::Timeout,
            message: "Antigravity 사용량 조회 시간이 초과되었습니다.".to_string(),
        })),
        CommandOutcome::Exited { status, stdout } => {
            if !status.success() {
                if status.code() == Some(2) {
                    return Err(PollError::Failure(ProviderFailure {
                        connection: ConnectionState::UnsupportedAuth,
                        issue_code: UsageIssueCode::ApiKeyAuthUnsupported,
                        message: "Antigravity가 API 키 인증으로 연결되어 있습니다. 계정 로그인 상태의 Antigravity CLI가 필요합니다.".to_string(),
                    }));
                }
                return Err(PollError::Failure(ProviderFailure {
                    connection: ConnectionState::Error,
                    issue_code: UsageIssueCode::QueryFailed,
                    message: "Antigravity 사용량을 조회하지 못했습니다.".to_string(),
                }));
            }
            parse_usage_response(&stdout, unix_timestamp())
        }
    }
}

fn run_usage_command(
    executable: &Path,
    working_dir: &Path,
    timeout: Duration,
    commands: &Receiver<ProviderCommand>,
) -> Result<CommandOutcome, std::io::Error> {
    // 셸을 거치지 않고 argv 배열을 직접 전달한다(Git Bash의 /usage 경로 변조 방지).
    let mut command = build_agy_command(executable, &USAGE_ARGV);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .current_dir(effective_working_dir(working_dir));

    let mut child = spawn_command(&mut command, "antigravity /usage")?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    if let Some(mut pipe) = stderr_pipe {
        let _ = thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = pipe.read_to_end(&mut sink);
        });
    }

    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            let stdout = stdout_reader.join().unwrap_or_default();
            return Ok(CommandOutcome::Exited { status, stdout });
        }

        loop {
            match commands.try_recv() {
                Ok(ProviderCommand::Refresh) => {
                    // 진행 중인 조회와 수동 새로고침을 합친다.
                }
                Ok(ProviderCommand::Shutdown) | Err(TryRecvError::Disconnected) => {
                    kill_process_tree(&mut child);
                    return Ok(CommandOutcome::Shutdown);
                }
                Err(TryRecvError::Empty) => break,
            }
        }

        if Instant::now() >= deadline {
            kill_process_tree(&mut child);
            return Ok(CommandOutcome::TimedOut);
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        thread::sleep(remaining.min(POLL_WAIT_STEP));
    }
}

fn kill_process_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let mut taskkill = build_command(Path::new("taskkill.exe"), &["/PID", &pid, "/T", "/F"]);
        let _ = taskkill
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn unsupported_usage_failure() -> ProviderFailure {
    ProviderFailure {
        connection: ConnectionState::CliUnsupported,
        issue_code: UsageIssueCode::CliUsageUnsupported,
        message: "설치된 Antigravity CLI가 구조화된 /usage 조회를 지원하지 않아 자동 조회를 중지했습니다.".to_string(),
    }
}

fn parse_usage_response(stdout: &[u8], observed_at: i64) -> Result<AntigravitySnapshot, PollError> {
    let root: Value = serde_json::from_slice(stdout).map_err(|_| {
        PollError::Failure(ProviderFailure {
            connection: ConnectionState::Error,
            issue_code: UsageIssueCode::ParseError,
            message: "Antigravity 사용량 응답을 해석할 수 없습니다.".to_string(),
        })
    })?;

    if has_positive_count(root.get("num_turns"))
        || has_positive_count(root.pointer("/usage/total_tokens"))
    {
        return Err(PollError::HaltUnsupported(unsupported_usage_failure()));
    }

    if root.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        return Err(PollError::Failure(ProviderFailure {
            connection: ConnectionState::Error,
            issue_code: UsageIssueCode::QueryFailed,
            message: "Antigravity 사용량 조회가 실패했습니다.".to_string(),
        }));
    }

    let Some(command) = root.get("command").and_then(Value::as_object) else {
        return Err(PollError::HaltUnsupported(unsupported_usage_failure()));
    };
    if command.get("name").and_then(Value::as_str) != Some("usage") {
        return Err(PollError::HaltUnsupported(unsupported_usage_failure()));
    }

    let windows = normalize_usage_groups(command.get("data"), observed_at);
    let featured_window_id = windows.first().map(|window| window.id.clone());
    Ok(AntigravitySnapshot {
        windows,
        featured_window_id,
        observed_at,
    })
}

fn has_positive_count(value: Option<&Value>) -> bool {
    let Some(value) = value else {
        return false;
    };
    if let Some(count) = value.as_u64() {
        return count > 0;
    }
    if let Some(count) = value.as_i64() {
        return count > 0;
    }
    value.as_f64().is_some_and(|count| count > 0.0)
}

struct ParsedBucket {
    bucket_id: String,
    group_name: Option<String>,
    remaining_percent: f64,
    used_percent: f64,
    window_duration_mins: Option<i64>,
    resets_at: Option<i64>,
}

fn normalize_usage_groups(data: Option<&Value>, observed_at: i64) -> Vec<UsageWindow> {
    let Some(groups) = data
        .and_then(|data| data.get("groups"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut parsed = Vec::new();
    for group in groups {
        let Some(group_obj) = group.as_object() else {
            continue;
        };
        let group_name = group_obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        let Some(buckets) = group_obj.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            if let Some(entry) = parse_bucket(bucket, group_name.clone()) {
                parsed.push(entry);
            }
        }
    }

    let mut id_counts: HashMap<String, usize> = HashMap::new();
    for entry in &parsed {
        *id_counts.entry(entry.bucket_id.clone()).or_insert(0) += 1;
    }

    let mut assigned_ids: HashSet<String> = HashSet::new();
    let mut windows = Vec::with_capacity(parsed.len());
    for entry in parsed {
        let duplicate = id_counts.get(&entry.bucket_id).copied().unwrap_or(0) > 1;
        let base_local_id = if duplicate {
            let slug = slugify_group_name(entry.group_name.as_deref());
            format!("{slug}-{}", entry.bucket_id)
        } else {
            entry.bucket_id
        };
        let mut local_id = base_local_id.clone();
        let mut suffix = 2_usize;
        while !assigned_ids.insert(local_id.clone()) {
            local_id = format!("{base_local_id}-{suffix}");
            suffix += 1;
        }
        windows.push(UsageWindow {
            id: namespaced_window_id(ProviderId::Antigravity, &local_id),
            provider: ProviderId::Antigravity,
            scope: ScopeKind::ModelGroup,
            scope_label: entry.group_name,
            role: UsageWindowRole::Regular,
            used_percent: Some(entry.used_percent),
            remaining_percent: Some(entry.remaining_percent),
            window_duration_mins: entry.window_duration_mins,
            resets_at: entry.resets_at,
            freshness: Freshness::Confirmed,
            observed_at: Some(observed_at),
        });
    }

    windows.sort_by(compare_windows);
    windows
}

fn parse_bucket(bucket: &Value, group_name: Option<String>) -> Option<ParsedBucket> {
    let bucket_obj = bucket.as_object()?;
    let bucket_id = bucket_obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?
        .to_string();
    let remaining_fraction = bucket_obj
        .get("remaining_fraction")
        .and_then(Value::as_f64)
        .filter(|fraction| fraction.is_finite() && (0.0..=1.0).contains(fraction))?;
    let remaining_percent = (remaining_fraction * 100.0).clamp(0.0, 100.0);
    let used_percent = (100.0 - remaining_percent).clamp(0.0, 100.0);
    let window_duration_mins = match bucket_obj.get("window").and_then(Value::as_str) {
        Some("5h") => Some(300),
        Some("weekly") => Some(10_080),
        _ => None,
    };
    let resets_at = bucket_obj
        .get("reset_time")
        .and_then(Value::as_str)
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|datetime| datetime.timestamp())
        .filter(|timestamp| *timestamp > 0);

    Some(ParsedBucket {
        bucket_id,
        group_name,
        remaining_percent,
        used_percent,
        window_duration_mins,
        resets_at,
    })
}

fn slugify_group_name(name: Option<&str>) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.unwrap_or_default().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_end_matches('-').to_string();
    if trimmed.is_empty() {
        "group".to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProviderUpdate;
    use serde_json::json;
    use std::sync::mpsc;

    const TEST_OBSERVED_AT: i64 = 1_795_900_000;

    fn unique_test_dir(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "quota-pacer-agy-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_fake_agy(dir: &Path, version: &str, script_body: &str) -> (PathBuf, PathBuf, PathBuf) {
        let script = dir.join("fake-agy.mjs");
        let argv_log = dir.join("argv.log");
        let count_log = dir.join("usage-calls.log");
        let auto_update_env_log = dir.join("auto-update-env.log");
        let argv_literal = serde_json::to_string(&argv_log.to_string_lossy()).unwrap();
        let count_literal = serde_json::to_string(&count_log.to_string_lossy()).unwrap();
        let auto_update_env_literal =
            serde_json::to_string(&auto_update_env_log.to_string_lossy()).unwrap();
        let version_literal = serde_json::to_string(version).unwrap();

        let source = format!(
            r#"import fs from "node:fs";
const args = process.argv.slice(2);
fs.appendFileSync({auto_update_env_literal}, (process.env.AGY_CLI_DISABLE_AUTO_UPDATE ?? "") + "\n");
if (args.length === 1 && args[0] === "--version") {{
  console.log({version_literal});
  process.exit(0);
}}
fs.appendFileSync({argv_literal}, JSON.stringify(args) + "\n");
fs.appendFileSync({count_literal}, "call\n");
const expected = ["-p", "/usage", "--output-format", "json"];
if (args.length !== expected.length || args.some((value, index) => value !== expected[index])) {{
  console.error("unexpected argv: " + JSON.stringify(args));
  process.exit(99);
}}
{script_body}
"#
        );
        fs::write(&script, source).unwrap();

        #[cfg(windows)]
        let executable = {
            let executable = dir.join("agy.cmd");
            fs::write(
                &executable,
                format!("@echo off\r\nnode \"{}\" %*\r\n", script.display()),
            )
            .unwrap();
            executable
        };

        #[cfg(not(windows))]
        let executable = {
            use std::os::unix::fs::PermissionsExt;
            let executable = dir.join("agy");
            fs::write(
                &executable,
                format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", script.display()),
            )
            .unwrap();
            let mut permissions = fs::metadata(&executable).unwrap().permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&executable, permissions).unwrap();
            executable
        };

        (executable, argv_log, count_log)
    }

    #[test]
    fn parses_phase0_fixture_with_two_groups_and_sentinel_reset_time() {
        let fixture = include_bytes!("../../fixtures/antigravity-usage.json");
        let snapshot = parse_usage_response(fixture, TEST_OBSERVED_AT).unwrap();

        assert_eq!(snapshot.windows.len(), 4);
        let by_id: HashMap<&str, &UsageWindow> = snapshot
            .windows
            .iter()
            .map(|window| (window.id.as_str(), window))
            .collect();

        let gemini_5h = by_id["antigravity/gemini-5h"];
        assert_eq!(gemini_5h.provider, ProviderId::Antigravity);
        assert_eq!(gemini_5h.scope, ScopeKind::ModelGroup);
        assert_eq!(gemini_5h.scope_label.as_deref(), Some("Gemini Models"));
        assert_eq!(gemini_5h.window_duration_mins, Some(300));
        assert!(gemini_5h.resets_at.is_some());
        assert!((gemini_5h.remaining_percent.unwrap() - 77.65817046165466).abs() < 1e-9);
        assert!((gemini_5h.used_percent.unwrap() - 22.34182953834534).abs() < 1e-9);

        let gemini_weekly = by_id["antigravity/gemini-weekly"];
        assert_eq!(gemini_weekly.window_duration_mins, Some(10_080));
        assert!(gemini_weekly.resets_at.is_some());

        let tp_weekly = by_id["antigravity/3p-weekly"];
        assert_eq!(
            tp_weekly.scope_label.as_deref(),
            Some("Claude and GPT models")
        );
        assert_eq!(tp_weekly.window_duration_mins, Some(10_080));
        assert_eq!(tp_weekly.resets_at, None);
        assert_eq!(tp_weekly.remaining_percent, Some(100.0));
        assert_eq!(tp_weekly.used_percent, Some(0.0));

        let tp_5h = by_id["antigravity/3p-5h"];
        assert_eq!(tp_5h.window_duration_mins, Some(300));
        assert_eq!(tp_5h.resets_at, None);
    }

    #[test]
    fn parses_weekly_only_response_as_valid_single_window() {
        let payload = serde_json::to_vec(&json!({
            "status": "SUCCESS",
            "num_turns": 0,
            "usage": { "total_tokens": 0 },
            "command": {
                "name": "usage",
                "data": {
                    "groups": [{
                        "name": "Gemini Models",
                        "buckets": [{
                            "id": "gemini-weekly",
                            "window": "weekly",
                            "remaining_fraction": 0.6,
                            "reset_time": "2026-12-04T13:04:30Z"
                        }]
                    }]
                }
            }
        }))
        .unwrap();

        let snapshot = parse_usage_response(&payload, TEST_OBSERVED_AT).unwrap();
        assert_eq!(snapshot.windows.len(), 1);
        assert_eq!(snapshot.windows[0].id, "antigravity/gemini-weekly");
        assert_eq!(snapshot.windows[0].window_duration_mins, Some(10_080));
        assert_eq!(snapshot.windows[0].remaining_percent, Some(60.0));
    }

    #[test]
    fn drops_invalid_fraction_and_keeps_other_buckets_and_unknown_windows() {
        let payload = serde_json::to_vec(&json!({
            "status": "SUCCESS",
            "num_turns": 0,
            "usage": { "total_tokens": 0 },
            "command": {
                "name": "usage",
                "data": {
                    "groups": [{
                        "name": "Gemini Models",
                        "buckets": [
                            { "id": "neg", "window": "5h", "remaining_fraction": -0.1 },
                            { "id": "over", "window": "5h", "remaining_fraction": 1.2 },
                            { "id": "nan-str", "window": "5h", "remaining_fraction": "NaN" },
                            { "window": "5h", "remaining_fraction": 0.5 },
                            { "id": "missing-frac", "window": "5h" },
                            {
                                "id": "custom-period",
                                "window": "monthly",
                                "remaining_fraction": 0.4,
                                "reset_time": "not-a-timestamp",
                                "unknownExtra": true
                            }
                        ]
                    }]
                }
            }
        }))
        .unwrap();

        let snapshot = parse_usage_response(&payload, TEST_OBSERVED_AT).unwrap();
        assert_eq!(snapshot.windows.len(), 1);
        assert_eq!(snapshot.windows[0].id, "antigravity/custom-period");
        assert_eq!(snapshot.windows[0].window_duration_mins, None);
        assert_eq!(snapshot.windows[0].resets_at, None);
        assert_eq!(snapshot.windows[0].remaining_percent, Some(40.0));
    }

    #[test]
    fn disambiguates_duplicate_bucket_ids_with_group_slug() {
        let payload = serde_json::to_vec(&json!({
            "status": "SUCCESS",
            "num_turns": 0,
            "usage": { "total_tokens": 0 },
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [{
                                "id": "weekly",
                                "window": "weekly",
                                "remaining_fraction": 0.7
                            }]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [{
                                "id": "weekly",
                                "window": "weekly",
                                "remaining_fraction": 0.9
                            }]
                        }
                    ]
                }
            }
        }))
        .unwrap();

        let snapshot = parse_usage_response(&payload, TEST_OBSERVED_AT).unwrap();
        let ids: Vec<&str> = snapshot
            .windows
            .iter()
            .map(|window| window.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "antigravity/gemini-models-weekly",
                "antigravity/claude-and-gpt-models-weekly"
            ]
        );
    }

    #[test]
    fn parses_version_gate_for_antigravity_cli() {
        assert_eq!(parse_semver("1.1.10"), Some((1, 1, 10)));
        assert_eq!(parse_semver("1.1.11"), Some((1, 1, 11)));
        assert_eq!(parse_semver("agy 1.5.19"), Some((1, 5, 19)));
        assert_eq!(parse_semver("v1.5.19-beta.1"), Some((1, 5, 19)));
        assert_eq!(parse_semver("unknown"), None);
    }

    #[test]
    fn rejects_cli_below_minimum_version_without_running_usage() {
        let dir = unique_test_dir("version-too-old");
        let (executable, _argv_log, count_log) = write_fake_agy(&dir, "1.1.10", "process.exit(0);");
        let adapter = AntigravityAdapter::new(dir.clone());

        assert!(adapter.inspect_cli(Some(executable.clone())).is_err());

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (update_tx, update_rx) = mpsc::channel::<ProviderUpdate>();
        let ctx = ProviderRunContext::new(
            ProviderId::Antigravity,
            1,
            Some(executable),
            false,
            cmd_rx,
            move |update| update_tx.send(update).is_ok(),
        );
        let worker = thread::spawn(move || adapter.run(ctx));

        let first = update_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(first.kind, ProviderUpdateKind::Connecting));
        let second = update_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(
            second.kind,
            ProviderUpdateKind::Failure(ProviderFailure {
                connection: ConnectionState::CliUnsupported,
                ..
            })
        ));
        assert!(!count_log.exists());

        let _ = cmd_tx.send(ProviderCommand::Shutdown);
        worker.join().unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn accepts_supported_cli_versions_and_verifies_usage_argv_and_auto_update_env() {
        for version in ["1.1.11", "agy 1.5.19"] {
            let dir = unique_test_dir("supported-version");
            let fixture = include_str!("../../fixtures/antigravity-usage.json");
            let fixture_literal = serde_json::to_string(fixture).unwrap();
            let (executable, argv_log, _count_log) = write_fake_agy(
                &dir,
                version,
                &format!("process.stdout.write({fixture_literal}); process.exit(0);"),
            );
            let adapter = AntigravityAdapter::new(dir.clone());
            let info = adapter.inspect_cli(Some(executable.clone())).unwrap();
            assert!(info.meets_recommended_version);

            let (_cmd_tx, cmd_rx) = mpsc::channel();
            let snapshot = poll_usage(&executable, &dir, Duration::from_secs(5), &cmd_rx).unwrap();
            assert_eq!(snapshot.windows.len(), 4);

            let recorded_argv = fs::read_to_string(&argv_log).unwrap();
            assert_eq!(
                recorded_argv.trim(),
                r#"["-p","/usage","--output-format","json"]"#
            );
            let recorded_auto_update_env =
                fs::read_to_string(dir.join("auto-update-env.log")).unwrap();
            assert_eq!(
                recorded_auto_update_env.lines().collect::<Vec<_>>(),
                ["true", "true"]
            );
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn classifies_exit_code_2_non_zero_and_non_json_without_leaking_output() {
        // Exit code 2 -> UnsupportedAuth
        let dir = unique_test_dir("exit-code-2");
        let (executable, _, _) = write_fake_agy(
            &dir,
            "1.5.19",
            r#"console.error("SECRET_EMAIL@example.com"); process.exit(2);"#,
        );
        let (_cmd_tx, cmd_rx) = mpsc::channel();
        let err = poll_usage(&executable, &dir, Duration::from_secs(5), &cmd_rx)
            .err()
            .unwrap();
        match err {
            PollError::Failure(failure) => {
                assert_eq!(failure.connection, ConnectionState::UnsupportedAuth);
                assert!(!failure.message.contains("SECRET_EMAIL"));
            }
            other => panic!("expected UnsupportedAuth, got {other:?}"),
        }
        let _ = fs::remove_dir_all(dir);

        // Non-zero exit code (not 2) -> Error without stderr leak
        let dir = unique_test_dir("exit-code-1");
        let (executable, _, _) = write_fake_agy(
            &dir,
            "1.5.19",
            r#"console.error("SENSITIVE_TOKEN_123"); process.exit(1);"#,
        );
        let (_cmd_tx, cmd_rx) = mpsc::channel();
        let err = poll_usage(&executable, &dir, Duration::from_secs(5), &cmd_rx)
            .err()
            .unwrap();
        match err {
            PollError::Failure(failure) => {
                assert_eq!(failure.connection, ConnectionState::Error);
                assert!(!failure.message.contains("SENSITIVE_TOKEN_123"));
            }
            other => panic!("expected Error, got {other:?}"),
        }
        let _ = fs::remove_dir_all(dir);

        // Non-JSON stdout -> Error without stdout leak
        let dir = unique_test_dir("non-json");
        let (executable, _, _) = write_fake_agy(
            &dir,
            "1.5.19",
            r#"console.log("PRIVATE_ACCOUNT_DUMP"); process.exit(0);"#,
        );
        let (_cmd_tx, cmd_rx) = mpsc::channel();
        let err = poll_usage(&executable, &dir, Duration::from_secs(5), &cmd_rx)
            .err()
            .unwrap();
        match err {
            PollError::Failure(failure) => {
                assert_eq!(failure.connection, ConnectionState::Error);
                assert!(!failure.message.contains("PRIVATE_ACCOUNT_DUMP"));
            }
            other => panic!("expected Error, got {other:?}"),
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn timeout_kills_the_hung_process_and_reports_error() {
        let dir = unique_test_dir("timeout");
        let pid_file = dir.join("child.pid");
        let pid_literal = serde_json::to_string(&pid_file.to_string_lossy()).unwrap();
        let (executable, _, _) = write_fake_agy(
            &dir,
            "1.5.19",
            &format!(
                r#"fs.writeFileSync({pid_literal}, String(process.pid)); setTimeout(() => process.exit(0), 15000);"#
            ),
        );
        let adapter = AntigravityAdapter::with_timeout(dir.clone(), Duration::from_millis(400));
        let (_cmd_tx, cmd_rx) = mpsc::channel();
        let started = Instant::now();
        let err = poll_usage(&executable, &dir, adapter.poll_timeout, &cmd_rx)
            .err()
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(matches!(
            err,
            PollError::Failure(ProviderFailure {
                connection: ConnectionState::Error,
                ..
            })
        ));

        if let Ok(pid_text) = fs::read_to_string(&pid_file) {
            let pid = pid_text.trim();
            assert!(
                !is_process_alive(pid),
                "timed-out child process {pid} survived"
            );
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn halts_polling_when_num_turns_is_positive_until_explicit_refresh() {
        let dir = unique_test_dir("num-turns-guard");
        let (executable, _, count_log) = write_fake_agy(
            &dir,
            "1.5.19",
            r#"console.log(JSON.stringify({ status: "SUCCESS", num_turns: 1, usage: { total_tokens: 18000 } })); process.exit(0);"#,
        );
        let adapter = AntigravityAdapter::new(dir.clone());
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (update_tx, update_rx) = mpsc::channel::<ProviderUpdate>();
        let ctx = ProviderRunContext::new(
            ProviderId::Antigravity,
            1,
            Some(executable),
            false,
            cmd_rx,
            move |update| update_tx.send(update).is_ok(),
        );
        let worker = thread::spawn(move || adapter.run(ctx));

        let first = update_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(first.kind, ProviderUpdateKind::Connecting));
        let second = update_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(
            second.kind,
            ProviderUpdateKind::Failure(ProviderFailure {
                connection: ConnectionState::CliUnsupported,
                ..
            })
        ));

        // Polling must remain halted with no additional invocations.
        assert!(update_rx.recv_timeout(Duration::from_millis(350)).is_err());
        let calls = fs::read_to_string(&count_log).unwrap();
        assert_eq!(calls.lines().count(), 1);

        let _ = cmd_tx.send(ProviderCommand::Shutdown);
        worker.join().unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn status_not_success_and_missing_command_are_distinguished() {
        let error_status = serde_json::to_vec(&json!({
            "status": "ERROR",
            "num_turns": 0,
            "usage": { "total_tokens": 0 }
        }))
        .unwrap();
        assert!(matches!(
            parse_usage_response(&error_status, TEST_OBSERVED_AT),
            Err(PollError::Failure(ProviderFailure {
                connection: ConnectionState::Error,
                ..
            }))
        ));

        let missing_command = serde_json::to_vec(&json!({
            "status": "SUCCESS",
            "num_turns": 0,
            "usage": { "total_tokens": 0 }
        }))
        .unwrap();
        assert!(matches!(
            parse_usage_response(&missing_command, TEST_OBSERVED_AT),
            Err(PollError::HaltUnsupported(ProviderFailure {
                connection: ConnectionState::CliUnsupported,
                ..
            }))
        ));
    }

    #[test]
    #[ignore = "개발 환경에 로그인된 agy가 있을 때 수동으로 실행"]
    fn polls_installed_antigravity_cli_without_consuming_turns() {
        let adapter = AntigravityAdapter::new(env::temp_dir());
        let executable = adapter
            .resolve_executable(None)
            .unwrap_or_else(|failure| panic!("agy resolution failed: {}", failure.message));
        let cli = validate_compatible_cli(&executable, &adapter.working_dir)
            .unwrap_or_else(|error| panic!("agy version check failed: {error}"));
        assert!(cli.meets_recommended_version);

        let (_cmd_tx, cmd_rx) = mpsc::channel();
        let outcome =
            run_usage_command(&executable, &adapter.working_dir, POLL_TIMEOUT, &cmd_rx).unwrap();
        let CommandOutcome::Exited { status, stdout } = outcome else {
            panic!("agy /usage did not exit cleanly");
        };
        assert!(status.success(), "agy /usage exited with {status}");
        let raw: Value = serde_json::from_slice(&stdout).unwrap();
        assert_eq!(raw.get("num_turns").and_then(Value::as_u64), Some(0));
        assert_eq!(
            raw.pointer("/usage/total_tokens").and_then(Value::as_u64),
            Some(0)
        );
        let snapshot = parse_usage_response(&stdout, unix_timestamp()).unwrap();
        assert!(!snapshot.windows.is_empty());
    }

    fn is_process_alive(pid: &str) -> bool {
        #[cfg(windows)]
        {
            let output = build_command(
                Path::new("tasklist.exe"),
                &["/FI", &format!("PID eq {pid}"), "/NH"],
            )
            .output();
            output
                .map(|output| String::from_utf8_lossy(&output.stdout).contains(pid))
                .unwrap_or(false)
        }
        #[cfg(not(windows))]
        {
            std::process::Command::new("kill")
                .args(["-0", pid])
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        }
    }
}
