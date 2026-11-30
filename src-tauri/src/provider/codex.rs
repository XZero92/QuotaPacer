use crate::provider::cli_locator::{
    build_command, output_command, resolve_executable, spawn_command, CliLocatorSpec,
};
use crate::provider::{
    CliInfo, ProviderAdapter, ProviderCommand, ProviderFailure, ProviderRunContext,
    ProviderUpdateKind, RetryBackoff,
};
use crate::usage::{
    compare_windows, namespaced_window_id, unix_timestamp, ConnectionState, Freshness, ProviderId,
    ScopeKind, UsageIssueCode, UsageWindow, UsageWindowRole,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const RECOMMENDED_VERSION: (u64, u64, u64) = (0, 144, 6);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_secs(60);
const EVENT_REFRESH_DELAY: Duration = Duration::from_millis(500);

const CODEX_CLI_SPEC: CliLocatorSpec<'static> = CliLocatorSpec {
    display_name: "Codex CLI",
    binary_name: "codex",
    env_var: "CODEX_CLI_PATH",
    default_paths: &[],
};

#[derive(Clone, Copy, Debug, Default)]
pub struct CodexAdapter;

impl ProviderAdapter for CodexAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::Codex
    }

    fn resolve_executable(&self, explicit: Option<&Path>) -> Result<PathBuf, ProviderFailure> {
        resolve_executable(&CODEX_CLI_SPEC, explicit).map_err(|error| ProviderFailure {
            connection: ConnectionState::CliMissing,
            issue_code: error.issue_code,
            message: error.message,
        })
    }

    fn inspect_cli(&self, explicit: Option<PathBuf>) -> Result<CliInfo, String> {
        let executable = self
            .resolve_executable(explicit.as_deref())
            .map_err(|failure| failure.message)?;
        validate_compatible_cli(&executable).map_err(|failure| failure.message)
    }

    fn run(&self, mut ctx: ProviderRunContext) {
        let mut client: Option<RpcProcess> = None;
        let mut next_action = Instant::now();
        let mut backoff = RetryBackoff::default();

        loop {
            if let Some(rpc) = client.as_mut() {
                while let Ok(notification) = rpc.notifications.try_recv() {
                    match notification
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                    {
                        "account/rateLimits/updated" => {
                            next_action = Instant::now() + EVENT_REFRESH_DELAY;
                        }
                        "account/updated" => {
                            next_action = Instant::now();
                        }
                        "_process/exited" => {
                            if !ctx.emit(ProviderUpdateKind::Failure(ProviderFailure {
                                connection: ConnectionState::Error,
                                issue_code: UsageIssueCode::ProcessExited,
                                message: "Codex app-server가 종료되었습니다.".to_string(),
                            })) {
                                return;
                            }
                            client = None;
                            next_action = Instant::now() + backoff.next_delay();
                            break;
                        }
                        _ => {}
                    }
                }
            }

            if Instant::now() >= next_action {
                if let Some(rpc) = client.as_mut() {
                    match fetch_rate_limits(rpc) {
                        Ok(snapshot) => {
                            if !ctx.emit(snapshot.into_update()) {
                                return;
                            }
                            backoff.reset();
                            next_action = Instant::now() + POLL_INTERVAL;
                        }
                        Err(failure) => {
                            if !ctx.emit(ProviderUpdateKind::Failure(failure)) {
                                return;
                            }
                            client = None;
                            next_action = Instant::now() + backoff.next_delay();
                        }
                    }
                } else {
                    if !ctx.emit(ProviderUpdateKind::Connecting) {
                        return;
                    }
                    match connect(self, ctx.executable_path.as_deref()) {
                        Ok((rpc, snapshot)) => {
                            client = Some(rpc);
                            if !ctx.emit(snapshot.into_update()) {
                                return;
                            }
                            backoff.reset();
                            next_action = Instant::now() + POLL_INTERVAL;
                        }
                        Err(failure) => {
                            if !ctx.emit(ProviderUpdateKind::Failure(failure)) {
                                return;
                            }
                            next_action = Instant::now() + backoff.next_delay();
                        }
                    }
                }
            }

            let wait = next_action
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(200));
            match ctx.commands.recv_timeout(wait) {
                Ok(ProviderCommand::Refresh) => next_action = Instant::now(),
                Ok(ProviderCommand::Shutdown) => break,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }
}

struct CodexSnapshot {
    windows: Vec<UsageWindow>,
    fallback_active: bool,
    featured_window_id: Option<String>,
    observed_at: i64,
    warning_code: Option<UsageIssueCode>,
    warning: Option<String>,
}

impl CodexSnapshot {
    fn into_update(self) -> ProviderUpdateKind {
        ProviderUpdateKind::Snapshot {
            windows: self.windows,
            fallback_active: self.fallback_active,
            extra_usage: None,
            featured_window_id: self.featured_window_id,
            observed_at: self.observed_at,
            warning_code: self.warning_code,
            warning: self.warning,
        }
    }
}

fn rpc_failure(issue_code: UsageIssueCode, message: String) -> ProviderFailure {
    ProviderFailure {
        connection: ConnectionState::Error,
        issue_code,
        message,
    }
}

fn connect(
    adapter: &CodexAdapter,
    explicit_path: Option<&Path>,
) -> Result<(RpcProcess, CodexSnapshot), ProviderFailure> {
    let executable = adapter.resolve_executable(explicit_path)?;
    let cli = validate_compatible_cli(&executable)?;

    let mut rpc = RpcProcess::spawn(&executable)
        .map_err(|message| rpc_failure(UsageIssueCode::QueryFailed, message))?;
    if !cli.meets_recommended_version {
        rpc.compatibility_warning_code = Some(UsageIssueCode::RecommendedVersionWarning);
        rpc.compatibility_warning = Some(format!(
            "Codex CLI 0.144.6 이상을 권장합니다. 현재 버전: {}",
            cli.version
        ));
    }

    rpc.request(
        "initialize",
        Some(json!({
            "clientInfo": {
                "name": "quota_pacer",
                "title": "QuotaPacer",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
    )?;
    rpc.notify("initialized", Some(json!({})))
        .map_err(|message| rpc_failure(UsageIssueCode::QueryFailed, message))?;

    let account = rpc.request("account/read", Some(json!({ "refreshToken": false })))?;
    validate_account(&account)?;

    let snapshot = fetch_rate_limits(&mut rpc)?;
    Ok((rpc, snapshot))
}

fn validate_account(value: &Value) -> Result<(), ProviderFailure> {
    let account_type = value.pointer("/account/type").and_then(Value::as_str);
    match account_type {
        Some("chatgpt" | "chatgptAuthTokens" | "agentIdentity" | "personalAccessToken") => Ok(()),
        Some("apiKey" | "amazonBedrock") => Err(ProviderFailure {
            connection: ConnectionState::UnsupportedAuth,
            issue_code: UsageIssueCode::ApiKeyAuthUnsupported,
            message: "ChatGPT 계정으로 로그인한 Codex CLI가 필요합니다.".to_string(),
        }),
        Some(_) => Err(ProviderFailure {
            connection: ConnectionState::UnsupportedAuth,
            issue_code: UsageIssueCode::AuthUnsupported,
            message: "현재 Codex 인증 방식에서는 계정 사용량을 조회할 수 없습니다.".to_string(),
        }),
        None => Err(ProviderFailure {
            connection: ConnectionState::LoginRequired,
            issue_code: UsageIssueCode::LoginRequired,
            message: "터미널에서 `codex login`을 실행해 주세요.".to_string(),
        }),
    }
}

fn fetch_rate_limits(rpc: &mut RpcProcess) -> Result<CodexSnapshot, ProviderFailure> {
    let response = rpc.request("account/rateLimits/read", None)?;
    let observed_at = unix_timestamp();
    let windows = normalize_rate_limits(response, observed_at)
        .map_err(|message| rpc_failure(UsageIssueCode::ParseError, message))?;
    let fallback_active = is_luna_reserve_active(&windows);
    let featured_window_id = windows.first().map(|window| window.id.clone());
    Ok(CodexSnapshot {
        windows,
        fallback_active,
        featured_window_id,
        observed_at,
        warning_code: rpc.compatibility_warning_code,
        warning: rpc.compatibility_warning.clone(),
    })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRateLimitResponse {
    rate_limits: Option<RawRateLimitBucket>,
    rate_limits_by_limit_id: Option<HashMap<String, RawRateLimitBucket>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRateLimitBucket {
    limit_id: Option<String>,
    limit_name: Option<String>,
    primary: Option<RawRateLimitWindow>,
    secondary: Option<RawRateLimitWindow>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRateLimitWindow {
    used_percent: i32,
    window_duration_mins: Option<i64>,
    resets_at: Option<i64>,
}

pub fn normalize_rate_limits(value: Value, observed_at: i64) -> Result<Vec<UsageWindow>, String> {
    let response: RawRateLimitResponse = serde_json::from_value(value)
        .map_err(|error| format!("사용량 응답을 해석할 수 없습니다: {error}"))?;

    let mut buckets = if let Some(by_id) = response
        .rate_limits_by_limit_id
        .filter(|buckets| !buckets.is_empty())
    {
        by_id.into_iter().collect::<Vec<_>>()
    } else if let Some(bucket) = response.rate_limits {
        let id = bucket
            .limit_id
            .clone()
            .unwrap_or_else(|| "codex".to_string());
        vec![(id, bucket)]
    } else {
        Vec::new()
    };

    buckets.sort_by(|left, right| left.0.cmp(&right.0));

    let mut windows = Vec::new();
    for (map_id, bucket) in buckets {
        // `rateLimitsByLimitId` is the only identifier guaranteed to stay distinct
        // when a server payload reuses `limitId` for more than one bucket.
        let role = usage_window_role(&map_id, &bucket);
        if let Some(window) = bucket.primary {
            windows.push(to_usage_window(
                &map_id,
                bucket.limit_name.clone(),
                role,
                "primary",
                window,
                observed_at,
            ));
        }
        if let Some(window) = bucket.secondary {
            windows.push(to_usage_window(
                &map_id,
                bucket.limit_name.clone(),
                role,
                "secondary",
                window,
                observed_at,
            ));
        }
    }

    windows.sort_by(compare_windows);
    Ok(windows)
}

fn to_usage_window(
    bucket_id: &str,
    scope_label: Option<String>,
    role: UsageWindowRole,
    slot: &str,
    raw: RawRateLimitWindow,
    observed_at: i64,
) -> UsageWindow {
    let used_percent = raw.used_percent.clamp(0, 100);
    let local_id = format!("{bucket_id}:{slot}");
    UsageWindow {
        id: namespaced_window_id(ProviderId::Codex, &local_id),
        provider: ProviderId::Codex,
        scope: ScopeKind::Account,
        scope_label,
        role,
        used_percent: Some(f64::from(used_percent)),
        remaining_percent: Some(f64::from(100 - used_percent)),
        window_duration_mins: raw.window_duration_mins,
        resets_at: raw.resets_at.filter(|timestamp| *timestamp > 0),
        freshness: Freshness::Confirmed,
        observed_at: Some(observed_at),
    }
}

fn usage_window_role(map_id: &str, bucket: &RawRateLimitBucket) -> UsageWindowRole {
    if is_gpt_reserve_id(map_id)
        || bucket.limit_id.as_deref().is_some_and(is_gpt_reserve_id)
        || bucket.limit_name.as_deref().is_some_and(is_gpt_reserve_id)
    {
        UsageWindowRole::FallbackReserve
    } else {
        UsageWindowRole::Regular
    }
}

fn is_gpt_reserve_id(value: &str) -> bool {
    value == "gpt-reserve"
}

/// app-server does not expose whether Luna Reserve is currently selected. This is a
/// display-only inference: a remaining reserve window becomes preferred after any
/// regular window is exhausted.
pub fn is_luna_reserve_active(windows: &[UsageWindow]) -> bool {
    windows.iter().any(|window| {
        window.role == UsageWindowRole::FallbackReserve
            && window
                .remaining_percent
                .is_some_and(|percent| percent > 0.0)
    }) && windows.iter().any(|window| {
        window.role == UsageWindowRole::Regular
            && window
                .remaining_percent
                .is_some_and(|percent| percent <= 0.0)
    })
}

fn validate_cli(executable: &Path) -> Result<CliInfo, String> {
    let mut version_cmd = build_command(executable, &["--version"]);
    let version_output = output_command(&mut version_cmd, "codex --version")
        .map_err(|error| format!("Codex CLI를 실행할 수 없습니다: {error}"))?;
    if !version_output.status.success() {
        let detail = String::from_utf8_lossy(&version_output.stderr);
        return Err(format!(
            "Codex CLI 버전을 확인할 수 없습니다 ({}): {}",
            version_output.status,
            detail.trim()
        ));
    }
    let version_text = String::from_utf8_lossy(&version_output.stdout)
        .trim()
        .to_string();
    let parsed = parse_codex_version(&version_text);
    let mut help_cmd = build_command(executable, &["app-server", "--help"]);
    let help_output = output_command(&mut help_cmd, "codex app-server --help")
        .map_err(|error| format!("Codex app-server 지원 여부를 확인할 수 없습니다: {error}"))?;

    Ok(CliInfo {
        path: executable.to_string_lossy().into_owned(),
        version: version_text,
        meets_recommended_version: parsed
            .map(|version| version >= RECOMMENDED_VERSION)
            .unwrap_or(false),
        app_server_supported: help_output.status.success(),
    })
}

fn validate_compatible_cli(executable: &Path) -> Result<CliInfo, ProviderFailure> {
    let cli = validate_cli(executable).map_err(|message| ProviderFailure {
        connection: ConnectionState::CliUnsupported,
        issue_code: UsageIssueCode::CliAppServerUnsupported,
        message,
    })?;
    if !cli.app_server_supported {
        return Err(ProviderFailure {
            connection: ConnectionState::CliUnsupported,
            issue_code: UsageIssueCode::CliAppServerUnsupported,
            message: "설치된 Codex CLI가 app-server를 지원하지 않습니다.".to_string(),
        });
    }
    Ok(cli)
}

fn parse_codex_version(value: &str) -> Option<(u64, u64, u64)> {
    let version = value.split_whitespace().find(|part| {
        part.chars()
            .next()
            .map(|character| character.is_ascii_digit())
            .unwrap_or(false)
    })?;
    let mut parts = version.split('.').map(|part| part.parse::<u64>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

struct RpcProcess {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Arc<Mutex<HashMap<u64, Sender<Value>>>>,
    notifications: Receiver<Value>,
    next_id: AtomicU64,
    compatibility_warning_code: Option<UsageIssueCode>,
    compatibility_warning: Option<String>,
}

impl RpcProcess {
    fn spawn(executable: &Path) -> Result<Self, String> {
        let mut command = build_command(executable, &["app-server", "--stdio"]);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = spawn_command(&mut command, "codex app-server")
            .map_err(|error| format!("Codex app-server를 시작할 수 없습니다: {error}"))?;
        let stdin =
            Arc::new(Mutex::new(child.stdin.take().ok_or_else(|| {
                "app-server 표준입력을 열 수 없습니다.".to_string()
            })?));
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "app-server 표준출력을 열 수 없습니다.".to_string())?;
        let pending: Arc<Mutex<HashMap<u64, Sender<Value>>>> = Arc::new(Mutex::new(HashMap::new()));
        let reader_pending = pending.clone();
        let (notification_sender, notifications) = mpsc::channel();

        thread::Builder::new()
            .name("codex-app-server-stdout".to_string())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    let Ok(message) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if let Some(id) = message.get("id").and_then(Value::as_u64) {
                        if let Some(sender) = reader_pending
                            .lock()
                            .ok()
                            .and_then(|mut pending| pending.remove(&id))
                        {
                            let _ = sender.send(message);
                            continue;
                        }
                    }
                    let _ = notification_sender.send(message);
                }
                let _ = notification_sender.send(json!({ "method": "_process/exited" }));
            })
            .map_err(|error| format!("app-server 출력 리더를 시작할 수 없습니다: {error}"))?;

        if let Some(stderr) = child.stderr.take() {
            let _ = thread::Builder::new()
                .name("codex-app-server-stderr".to_string())
                .spawn(move || for _ in BufReader::new(stderr).lines() {});
        }

        Ok(Self {
            child,
            stdin,
            pending,
            notifications,
            next_id: AtomicU64::new(1),
            compatibility_warning_code: None,
            compatibility_warning: None,
        })
    }

    fn request(&mut self, method: &str, params: Option<Value>) -> Result<Value, ProviderFailure> {
        self.request_with_timeout(method, params, REQUEST_TIMEOUT)
    }

    fn request_with_timeout(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, ProviderFailure> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = mpsc::channel();
        self.pending
            .lock()
            .map_err(|_| {
                rpc_failure(
                    UsageIssueCode::QueryFailed,
                    "app-server 요청 상태를 잠글 수 없습니다.".to_string(),
                )
            })?
            .insert(id, sender);

        let mut message = json!({ "method": method, "id": id });
        if let Some(params) = params {
            message["params"] = params;
        }
        if let Err(error) = self.write_message(&message) {
            if let Ok(mut pending) = self.pending.lock() {
                pending.remove(&id);
            }
            return Err(rpc_failure(UsageIssueCode::QueryFailed, error));
        }

        let response = receiver.recv_timeout(timeout).map_err(|_| {
            rpc_failure(
                UsageIssueCode::Timeout,
                format!("app-server 요청 시간이 초과되었습니다: {method}"),
            )
        })?;
        if let Some(error) = response.get("error") {
            return Err(rpc_failure(
                UsageIssueCode::QueryFailed,
                format!("app-server 오류: {error}"),
            ));
        }
        Ok(response.get("result").cloned().unwrap_or(Value::Null))
    }

    fn notify(&self, method: &str, params: Option<Value>) -> Result<(), String> {
        let mut message = json!({ "method": method });
        if let Some(params) = params {
            message["params"] = params;
        }
        self.write_message(&message)
    }

    fn write_message(&self, message: &Value) -> Result<(), String> {
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| "app-server 표준입력을 잠글 수 없습니다.".to_string())?;
        serde_json::to_writer(&mut *stdin, message)
            .map_err(|error| format!("app-server 요청을 직렬화할 수 없습니다: {error}"))?;
        stdin
            .write_all(b"\n")
            .and_then(|_| stdin.flush())
            .map_err(|error| format!("app-server에 요청을 보낼 수 없습니다: {error}"))
    }
}

impl Drop for RpcProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::ProviderUsageState;
    use std::env;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    const TEST_OBSERVED_AT: i64 = 1_700_000_000;

    fn fake_cli() -> (PathBuf, PathBuf, PathBuf) {
        fake_cli_with_app_server_support(true)
    }

    fn fake_cli_with_app_server_support(app_server_supported: bool) -> (PathBuf, PathBuf, PathBuf) {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            env::temp_dir().join(format!("quota-pacer-test-{}-{}", std::process::id(), nonce));
        fs::create_dir_all(&directory).unwrap();
        let script = directory.join("fake-codex.mjs");
        let log = directory.join("protocol.log");
        let log_literal = serde_json::to_string(&log.to_string_lossy()).unwrap();
        let help_exit_code = i32::from(!app_server_supported);
        let source = format!(
            r#"import fs from "node:fs";
import readline from "node:readline";
const args = process.argv.slice(2);
if (args.includes("--version")) {{ console.log("codex-cli 0.144.6"); process.exit(0); }}
if (args[0] === "app-server" && args.includes("--help")) {{ console.log("Usage: codex app-server --stdio"); process.exit({help_exit_code}); }}
const log = {log_literal};
const input = readline.createInterface({{ input: process.stdin }});
input.on("line", (line) => {{
  const message = JSON.parse(line);
  fs.appendFileSync(log, `${{message.method}}:${{message.id ?? "notification"}}\n`);
  if (message.method === "hang") return;
  let result = {{}};
  if (message.method === "account/read") result = {{ account: {{ type: "chatgpt", planType: "free" }} }};
  if (message.method === "account/rateLimits/read") result = {{
    rateLimitsByLimitId: {{ codex: {{ limitId: "codex", planType: "plus", primary: {{ usedPercent: 40, windowDurationMins: 10080, resetsAt: 2000000000 }}, secondary: null }} }}
  }};
  if (message.id !== undefined) process.stdout.write(JSON.stringify({{ id: message.id, result }}) + "\n");
}});
"#
        );
        fs::write(&script, source).unwrap();

        #[cfg(windows)]
        let executable = {
            let executable = directory.join("codex.cmd");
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
            let executable = directory.join("codex");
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

        (directory, executable, log)
    }

    #[test]
    fn parses_current_and_future_cli_versions() {
        assert_eq!(parse_codex_version("codex-cli 0.144.6"), Some((0, 144, 6)));
        assert_eq!(parse_codex_version("codex-cli 1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_codex_version("unknown"), None);
    }

    #[test]
    fn selected_cli_must_support_app_server_before_it_is_accepted() {
        let (directory, executable, _) = fake_cli_with_app_server_support(false);

        let error = CodexAdapter.inspect_cli(Some(executable)).unwrap_err();

        assert!(error.contains("app-server를 지원하지 않습니다"));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn account_and_bucket_plan_mismatch_does_not_block_chatgpt_auth() {
        let account = json!({
            "account": { "type": "chatgpt", "planType": "free" },
            "requiresOpenaiAuth": true
        });
        assert!(validate_account(&account).is_ok());
    }

    #[test]
    fn unsupported_auth_is_distinct_from_missing_login() {
        let unsupported = validate_account(&json!({ "account": { "type": "apiKey" } }));
        assert_eq!(
            unsupported.err().unwrap().connection,
            ConnectionState::UnsupportedAuth
        );

        let missing = validate_account(&json!({ "account": null }));
        assert_eq!(
            missing.err().unwrap().connection,
            ConnectionState::LoginRequired
        );
    }

    #[test]
    fn fake_jsonl_server_verifies_handshake_weekly_snapshot_and_timeout() {
        let (directory, executable, log) = fake_cli();
        let (mut rpc, snapshot) = connect(&CodexAdapter, Some(executable.as_path()))
            .unwrap_or_else(|failure| {
                panic!("fake app-server connection failed: {}", failure.message)
            });

        assert_eq!(snapshot.windows.len(), 1);
        assert_eq!(snapshot.windows[0].id, "codex/codex:primary");
        assert_eq!(snapshot.windows[0].window_duration_mins, Some(10_080));
        let timeout_err = rpc
            .request_with_timeout("hang", None, Duration::from_millis(30))
            .unwrap_err();
        assert_eq!(timeout_err.issue_code, UsageIssueCode::Timeout);
        assert!(timeout_err.message.contains("시간이 초과"));

        drop(rpc);
        let protocol = fs::read_to_string(log).unwrap();
        let messages = protocol.lines().collect::<Vec<_>>();
        assert_eq!(messages[0], "initialize:1");
        assert_eq!(messages[1], "initialized:notification");
        assert_eq!(messages[2], "account/read:2");
        assert_eq!(messages[3], "account/rateLimits/read:3");
        assert_eq!(messages[4], "hang:4");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn weekly_only_is_a_valid_single_window() {
        let fixture =
            serde_json::from_str(include_str!("../../fixtures/weekly-only.json")).unwrap();
        let windows = normalize_rate_limits(fixture, TEST_OBSERVED_AT).unwrap();

        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].id, "codex/codex:primary");
        assert_eq!(windows[0].window_duration_mins, Some(10_080));
        assert_eq!(windows[0].remaining_percent, Some(60.0));
        assert!(!windows
            .iter()
            .any(|window| window.id.ends_with("secondary")));
    }

    #[test]
    fn multi_window_response_is_sorted_by_lowest_remaining() {
        let windows = normalize_rate_limits(
            json!({
                "rateLimitsByLimitId": {
                    "codex": {
                        "limitId": "codex",
                        "primary": { "usedPercent": 20, "windowDurationMins": 300, "resetsAt": 200 },
                        "secondary": { "usedPercent": 75, "windowDurationMins": 10080, "resetsAt": 300 }
                    }
                }
            }),
            TEST_OBSERVED_AT,
        )
        .unwrap();

        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].remaining_percent, Some(25.0));
        assert_eq!(windows[0].window_duration_mins, Some(10_080));
    }

    #[test]
    fn empty_multi_bucket_map_falls_back_to_single_bucket() {
        let windows = normalize_rate_limits(
            json!({
                "rateLimits": {
                    "limitId": "fallback",
                    "primary": { "usedPercent": 10, "windowDurationMins": 60, "resetsAt": null }
                },
                "rateLimitsByLimitId": {}
            }),
            TEST_OBSERVED_AT,
        )
        .unwrap();

        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].id, "codex/fallback:primary");
    }

    #[test]
    fn secondary_only_and_multiple_limit_ids_remain_independent() {
        let windows = normalize_rate_limits(
            json!({
                "rateLimitsByLimitId": {
                    "b": {
                        "primary": null,
                        "secondary": { "usedPercent": 30, "windowDurationMins": 10080 }
                    },
                    "a": {
                        "primary": { "usedPercent": 90, "windowDurationMins": 45 },
                        "secondary": null
                    }
                }
            }),
            TEST_OBSERVED_AT,
        )
        .unwrap();

        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].id, "codex/a:primary");
        assert_eq!(windows[1].id, "codex/b:secondary");
        assert_eq!(windows[1].window_duration_mins, Some(10_080));
    }

    #[test]
    fn missing_windows_produces_no_limits_instead_of_fake_percentages() {
        let windows = normalize_rate_limits(
            json!({
                "rateLimits": { "limitId": "codex", "primary": null, "secondary": null }
            }),
            TEST_OBSERVED_AT,
        )
        .unwrap();

        assert!(windows.is_empty());
        assert_eq!(
            ProviderUsageState::successful(
                ProviderId::Codex,
                windows,
                false,
                None,
                None,
                TEST_OBSERVED_AT,
                None,
                None,
            )
            .connection,
            ConnectionState::NoLimits
        );
    }

    #[test]
    fn percentages_are_clamped() {
        let windows = normalize_rate_limits(
            json!({
                "rateLimitsByLimitId": {
                    "a": { "primary": { "usedPercent": 120 } },
                    "b": { "primary": { "usedPercent": -4 } }
                }
            }),
            TEST_OBSERVED_AT,
        )
        .unwrap();

        assert_eq!(windows[0].remaining_percent, Some(0.0));
        assert_eq!(windows[1].remaining_percent, Some(100.0));
    }

    #[test]
    fn luna_reserve_is_classified_and_activated_only_after_regular_exhaustion() {
        let windows = normalize_rate_limits(
            json!({
                "rateLimitsByLimitId": {
                    "codex": {
                        "primary": { "usedPercent": 100, "windowDurationMins": 300 },
                        "secondary": { "usedPercent": 20, "windowDurationMins": 10080 }
                    },
                    "gpt-reserve": {
                        "limitId": "codex",
                        "limitName": "gpt-reserve",
                        "primary": { "usedPercent": 10, "windowDurationMins": 10080 },
                        "secondary": { "usedPercent": 50, "windowDurationMins": 300 }
                    }
                }
            }),
            TEST_OBSERVED_AT,
        )
        .unwrap();

        assert_eq!(
            windows
                .iter()
                .filter(|window| window.role == UsageWindowRole::FallbackReserve)
                .count(),
            2
        );
        assert!(is_luna_reserve_active(&windows));
        assert!(windows
            .iter()
            .filter(|window| window.role == UsageWindowRole::FallbackReserve)
            .all(|window| window.id.starts_with("codex/gpt-reserve:")));
    }

    #[test]
    fn luna_reserve_stays_inactive_without_remaining_reserve_or_regular_exhaustion() {
        let regular_remaining = normalize_rate_limits(
            json!({
                "rateLimitsByLimitId": {
                    "codex": { "primary": { "usedPercent": 90 } },
                    "gpt-reserve": { "primary": { "usedPercent": 10 } }
                }
            }),
            TEST_OBSERVED_AT,
        )
        .unwrap();
        let reserve_exhausted = normalize_rate_limits(
            json!({
                "rateLimitsByLimitId": {
                    "codex": { "primary": { "usedPercent": 100 } },
                    "gpt-reserve": { "primary": { "usedPercent": 100 } }
                }
            }),
            TEST_OBSERVED_AT,
        )
        .unwrap();

        assert!(!is_luna_reserve_active(&regular_remaining));
        assert!(!is_luna_reserve_active(&reserve_exhausted));
    }

    #[test]
    fn luna_reserve_can_be_identified_by_limit_name_when_the_map_key_is_opaque() {
        let windows = normalize_rate_limits(
            json!({
                "rateLimitsByLimitId": {
                    "server-assigned-reserve": {
                        "limitId": "codex",
                        "limitName": "gpt-reserve",
                        "primary": { "usedPercent": 10, "windowDurationMins": 10080 }
                    }
                }
            }),
            TEST_OBSERVED_AT,
        )
        .unwrap();

        assert_eq!(windows[0].id, "codex/server-assigned-reserve:primary");
        assert_eq!(windows[0].role, UsageWindowRole::FallbackReserve);
    }

    #[test]
    #[ignore = "개발 환경에 로그인된 Codex CLI가 있을 때 수동으로 실행"]
    fn connects_to_installed_codex_cli() {
        let (_rpc, snapshot) = connect(&CodexAdapter, None)
            .unwrap_or_else(|failure| panic!("real Codex CLI check failed: {}", failure.message));
        let state = ProviderUsageState::successful(
            ProviderId::Codex,
            snapshot.windows,
            snapshot.fallback_active,
            None,
            snapshot.featured_window_id,
            snapshot.observed_at,
            snapshot.warning_code,
            snapshot.warning,
        );
        assert!(matches!(
            state.connection,
            ConnectionState::Ready | ConnectionState::NoLimits
        ));
        println!("real CLI usage state: {state:?}");
    }
}
