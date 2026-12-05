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
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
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
        let (cli, _) =
            resolve_and_validate_compatible_cli(&executable).map_err(|failure| failure.message)?;
        Ok(cli)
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
    let (cli, target) = resolve_and_validate_compatible_cli(&executable)?;

    let mut rpc = match RpcProcess::spawn(&target) {
        Ok(rpc) => rpc,
        Err(_) if target.is_native_override() => {
            let fallback = CodexLaunchTarget::direct(&executable);
            RpcProcess::spawn(&fallback)
                .map_err(|message| rpc_failure(UsageIssueCode::QueryFailed, message))?
        }
        Err(message) => return Err(rpc_failure(UsageIssueCode::QueryFailed, message)),
    };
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

/// Upper bound when reading small npm shim scripts (`.cmd`/`.bat`/`.ps1`).
const MAX_SHIM_BYTES: u64 = 8 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CodexPlatformSpec {
    target_triple: &'static str,
    platform_package: &'static str,
    binary_name: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CodexLaunchTarget {
    /// Original shim or configured executable path reported in `CliInfo.path`.
    display_path: PathBuf,
    /// Actual executable invoked for version checks, `--help`, and `app-server`.
    executable: PathBuf,
    /// Canonical `@openai/codex` package root when bypassing the npm JS wrapper.
    managed_package_root: Option<PathBuf>,
    /// Legacy `vendor/<target-triple>/path` directory to prepend to `PATH` if present.
    prepend_path_dir: Option<PathBuf>,
}

impl CodexLaunchTarget {
    fn direct(path: &Path) -> Self {
        Self {
            display_path: path.to_path_buf(),
            executable: path.to_path_buf(),
            managed_package_root: None,
            prepend_path_dir: None,
        }
    }

    fn is_native_override(&self) -> bool {
        self.managed_package_root.is_some()
    }
}

/// Mirrors `node_modules/@openai/codex/bin/codex.js`'s platform/arch table.
fn codex_platform_spec(os: &str, arch: &str) -> Option<CodexPlatformSpec> {
    match (os, arch) {
        ("linux" | "android", "x86_64") => Some(CodexPlatformSpec {
            target_triple: "x86_64-unknown-linux-musl",
            platform_package: "@openai/codex-linux-x64",
            binary_name: "codex",
        }),
        ("linux" | "android", "aarch64") => Some(CodexPlatformSpec {
            target_triple: "aarch64-unknown-linux-musl",
            platform_package: "@openai/codex-linux-arm64",
            binary_name: "codex",
        }),
        ("macos", "x86_64") => Some(CodexPlatformSpec {
            target_triple: "x86_64-apple-darwin",
            platform_package: "@openai/codex-darwin-x64",
            binary_name: "codex",
        }),
        ("macos", "aarch64") => Some(CodexPlatformSpec {
            target_triple: "aarch64-apple-darwin",
            platform_package: "@openai/codex-darwin-arm64",
            binary_name: "codex",
        }),
        ("windows", "x86_64") => Some(CodexPlatformSpec {
            target_triple: "x86_64-pc-windows-msvc",
            platform_package: "@openai/codex-win32-x64",
            binary_name: "codex.exe",
        }),
        ("windows", "aarch64") => Some(CodexPlatformSpec {
            target_triple: "aarch64-pc-windows-msvc",
            platform_package: "@openai/codex-win32-arm64",
            binary_name: "codex.exe",
        }),
        _ => None,
    }
}

fn normalize_canonical_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(raw) = path.to_str() {
            if let Some(stripped) = raw.strip_prefix(r"\\?\") {
                if !stripped.starts_with(r"UNC\") {
                    return PathBuf::from(stripped);
                }
            }
        }
    }
    path
}

fn canonicalize_normalized(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok().map(normalize_canonical_path)
}

fn read_small_text_file(path: &Path) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_SHIM_BYTES {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn contains_non_npm_shim_marker(lower_content: &str) -> bool {
    lower_content.contains(".pnpm")
        || lower_content.contains("volta")
        || lower_content.contains(".bun/install/global")
        || lower_content.contains(r".bun\install\global")
}

fn shim_references_npm_codex_js(extension: &str, content: &str) -> bool {
    let normalized = content.replace('/', "\\").to_ascii_lowercase();
    if contains_non_npm_shim_marker(&normalized) {
        return false;
    }
    match extension {
        "cmd" | "bat" => [
            r"%dp0%\node_modules\@openai\codex\bin\codex.js",
            r"%dp0%node_modules\@openai\codex\bin\codex.js",
            r"%~dp0\node_modules\@openai\codex\bin\codex.js",
            r"%~dp0node_modules\@openai\codex\bin\codex.js",
        ]
        .iter()
        .any(|needle| normalized.contains(needle)),
        "ps1" => normalized.contains(r"$basedir\node_modules\@openai\codex\bin\codex.js"),
        _ => false,
    }
}

fn package_root_from_codex_js_path(codex_js: &Path) -> Option<PathBuf> {
    let parts = codex_js
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let len = parts.len();
    if len < 5 {
        return None;
    }
    if parts[len - 5] != "node_modules"
        || parts[len - 4] != "@openai"
        || parts[len - 3] != "codex"
        || parts[len - 2] != "bin"
        || parts[len - 1] != "codex.js"
    {
        return None;
    }
    codex_js.parent()?.parent().map(Path::to_path_buf)
}

fn is_non_npm_managed_package(package_root: &Path, shim_dir: Option<&Path>) -> bool {
    let root_lower = package_root
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    if root_lower.contains("/.pnpm/") || root_lower.contains("/.bun/install/global") {
        return true;
    }

    let mut search_roots = vec![package_root];
    if let Some(dir) = shim_dir {
        if dir != package_root {
            search_roots.push(dir);
        }
    }

    for start in search_roots {
        let mut current = Some(start);
        while let Some(dir) = current {
            let node_modules = dir.join("node_modules");
            if node_modules.join(".modules.yaml").exists() {
                let candidate = node_modules.join("@openai").join("codex");
                if canonicalize_normalized(&candidate).as_deref() == Some(package_root) {
                    return true;
                }
            }
            if dir.file_name().and_then(|name| name.to_str()) == Some("packages")
                && dir.join("@openai").join("codex.json").is_file()
            {
                return true;
            }
            current = dir.parent();
        }
    }
    false
}

fn verify_npm_codex_package_root(
    candidate_root: &Path,
    shim_dir: Option<&Path>,
) -> Option<PathBuf> {
    let package_root = canonicalize_normalized(candidate_root)?;
    if !package_root.join("bin").join("codex.js").is_file() {
        return None;
    }
    let pkg_json_text = fs::read_to_string(package_root.join("package.json")).ok()?;
    let pkg_json: Value = serde_json::from_str(&pkg_json_text).ok()?;
    if pkg_json.get("name").and_then(Value::as_str) != Some("@openai/codex") {
        return None;
    }
    if is_non_npm_managed_package(&package_root, shim_dir) {
        return None;
    }
    Some(package_root)
}

fn resolve_codex_package_root_from_shim(shim_path: &Path) -> Option<PathBuf> {
    let shim_dir = shim_path.parent();
    if fs::symlink_metadata(shim_path)
        .ok()
        .is_some_and(|metadata| metadata.file_type().is_symlink())
    {
        let resolved_js = canonicalize_normalized(shim_path)?;
        let candidate_root = package_root_from_codex_js_path(&resolved_js)?;
        return verify_npm_codex_package_root(&candidate_root, shim_dir);
    }

    let extension = shim_path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())?;
    if !matches!(extension.as_str(), "cmd" | "bat" | "ps1") {
        return None;
    }
    let content = read_small_text_file(shim_path)?;
    if !shim_references_npm_codex_js(&extension, &content) {
        return None;
    }
    let candidate_root = shim_dir?.join("node_modules").join("@openai").join("codex");
    verify_npm_codex_package_root(&candidate_root, shim_dir)
}

/// Mirrors Node's `require.resolve("${platformPackage}/package.json")` from
/// `codex_package_root`, falling back to legacy `<codex_package_root>/vendor`.
fn resolve_vendor_root(codex_package_root: &Path, platform_package: &str) -> PathBuf {
    let mut parts = platform_package.split('/');
    let first = parts.next().unwrap_or(platform_package);
    let second = parts.next();

    let mut current = Some(codex_package_root);
    while let Some(dir) = current {
        let mut pkg_dir = dir.join("node_modules").join(first);
        if let Some(sub) = second {
            pkg_dir = pkg_dir.join(sub);
        }
        if pkg_dir.join("package.json").is_file() {
            return pkg_dir.join("vendor");
        }
        current = dir.parent();
    }
    codex_package_root.join("vendor")
}

fn resolve_npm_native_target_from_package_root(
    display_path: &Path,
    package_root: PathBuf,
    os: &str,
    arch: &str,
) -> Option<CodexLaunchTarget> {
    let spec = codex_platform_spec(os, arch)?;
    let vendor_root = resolve_vendor_root(&package_root, spec.platform_package);
    let arch_root = vendor_root.join(spec.target_triple);
    let binary_path = arch_root.join("bin").join(spec.binary_name);
    if !binary_path.is_file() {
        return None;
    }
    let executable = canonicalize_normalized(&binary_path).unwrap_or(binary_path);
    let legacy_path_dir = arch_root.join("path");
    let prepend_path_dir = legacy_path_dir
        .is_dir()
        .then(|| canonicalize_normalized(&legacy_path_dir).unwrap_or(legacy_path_dir));

    Some(CodexLaunchTarget {
        display_path: display_path.to_path_buf(),
        executable,
        managed_package_root: Some(package_root),
        prepend_path_dir,
    })
}

fn resolve_npm_native_target_for(
    display_path: &Path,
    os: &str,
    arch: &str,
) -> Option<CodexLaunchTarget> {
    let package_root = resolve_codex_package_root_from_shim(display_path)?;
    resolve_npm_native_target_from_package_root(display_path, package_root, os, arch)
}

fn resolve_launch_target(display_path: &Path) -> CodexLaunchTarget {
    resolve_npm_native_target_for(display_path, env::consts::OS, env::consts::ARCH)
        .unwrap_or_else(|| CodexLaunchTarget::direct(display_path))
}

fn prepend_path_env(path_dir: &Path, existing_path: Option<OsString>) -> Option<OsString> {
    let mut entries = vec![path_dir.to_path_buf()];
    if let Some(existing) = existing_path {
        entries.extend(env::split_paths(&existing));
    }
    env::join_paths(entries).ok()
}

fn build_codex_command(target: &CodexLaunchTarget, arguments: &[&str]) -> Command {
    let mut command = build_command(&target.executable, arguments);
    if let Some(package_root) = &target.managed_package_root {
        command.env_remove("CODEX_MANAGED_BY_NPM");
        command.env_remove("CODEX_MANAGED_BY_BUN");
        command.env_remove("CODEX_MANAGED_BY_PNPM");
        command.env_remove("CODEX_MANAGED_BY_VITE_PLUS");
        command.env("CODEX_MANAGED_BY_NPM", "1");
        command.env("CODEX_MANAGED_PACKAGE_ROOT", package_root);
    }
    if let Some(path_dir) = &target.prepend_path_dir {
        if let Some(joined) = prepend_path_env(path_dir, env::var_os("PATH")) {
            command.env("PATH", joined);
        }
    }
    command
}

fn validate_target(target: &CodexLaunchTarget) -> Result<CliInfo, String> {
    let mut version_cmd = build_codex_command(target, &["--version"]);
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
    let mut help_cmd = build_codex_command(target, &["app-server", "--help"]);
    let help_output = output_command(&mut help_cmd, "codex app-server --help")
        .map_err(|error| format!("Codex app-server 지원 여부를 확인할 수 없습니다: {error}"))?;

    Ok(CliInfo {
        path: target.display_path.to_string_lossy().into_owned(),
        version: version_text,
        meets_recommended_version: parsed
            .map(|version| version >= RECOMMENDED_VERSION)
            .unwrap_or(false),
        app_server_supported: help_output.status.success(),
    })
}

fn validate_compatible_target(target: &CodexLaunchTarget) -> Result<CliInfo, ProviderFailure> {
    let cli = validate_target(target).map_err(|message| ProviderFailure {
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

fn resolve_and_validate_compatible_cli(
    display_path: &Path,
) -> Result<(CliInfo, CodexLaunchTarget), ProviderFailure> {
    let primary = resolve_launch_target(display_path);
    match validate_compatible_target(&primary) {
        Ok(cli) => Ok((cli, primary)),
        Err(_) if primary.is_native_override() => {
            let fallback = CodexLaunchTarget::direct(display_path);
            let cli = validate_compatible_target(&fallback)?;
            Ok((cli, fallback))
        }
        Err(failure) => Err(failure),
    }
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
    fn spawn(target: &CodexLaunchTarget) -> Result<Self, String> {
        let mut command = build_codex_command(target, &["app-server", "--stdio"]);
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
    fn maps_codex_platform_specs_for_windows_macos_and_linux_musl() {
        assert_eq!(
            codex_platform_spec("windows", "x86_64"),
            Some(CodexPlatformSpec {
                target_triple: "x86_64-pc-windows-msvc",
                platform_package: "@openai/codex-win32-x64",
                binary_name: "codex.exe",
            })
        );
        assert_eq!(
            codex_platform_spec("windows", "aarch64"),
            Some(CodexPlatformSpec {
                target_triple: "aarch64-pc-windows-msvc",
                platform_package: "@openai/codex-win32-arm64",
                binary_name: "codex.exe",
            })
        );
        assert_eq!(
            codex_platform_spec("macos", "x86_64"),
            Some(CodexPlatformSpec {
                target_triple: "x86_64-apple-darwin",
                platform_package: "@openai/codex-darwin-x64",
                binary_name: "codex",
            })
        );
        assert_eq!(
            codex_platform_spec("macos", "aarch64"),
            Some(CodexPlatformSpec {
                target_triple: "aarch64-apple-darwin",
                platform_package: "@openai/codex-darwin-arm64",
                binary_name: "codex",
            })
        );
        assert_eq!(
            codex_platform_spec("linux", "x86_64"),
            Some(CodexPlatformSpec {
                target_triple: "x86_64-unknown-linux-musl",
                platform_package: "@openai/codex-linux-x64",
                binary_name: "codex",
            })
        );
        assert_eq!(
            codex_platform_spec("linux", "aarch64"),
            Some(CodexPlatformSpec {
                target_triple: "aarch64-unknown-linux-musl",
                platform_package: "@openai/codex-linux-arm64",
                binary_name: "codex",
            })
        );
        assert_eq!(codex_platform_spec("freebsd", "x86_64"), None);
    }

    fn unique_npm_test_dir(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "quota-pacer-codex-npm-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_npm_codex_package(prefix: &Path) -> PathBuf {
        let pkg_root = prefix.join("node_modules").join("@openai").join("codex");
        fs::create_dir_all(pkg_root.join("bin")).unwrap();
        fs::write(
            pkg_root.join("package.json"),
            r#"{"name":"@openai/codex","version":"0.172.0","bin":{"codex":"bin/codex.js"}}"#,
        )
        .unwrap();
        fs::write(
            pkg_root.join("bin").join("codex.js"),
            "#!/usr/bin/env node\n",
        )
        .unwrap();
        pkg_root
    }

    fn write_windows_npm_shims(prefix: &Path) -> (PathBuf, PathBuf) {
        let cmd_shim = prefix.join("codex.cmd");
        fs::write(
            &cmd_shim,
            "@ECHO off\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n",
        )
        .unwrap();
        let ps1_shim = prefix.join("codex.ps1");
        fs::write(
            &ps1_shim,
            "#!/usr/bin/env pwsh\n& \"node\" \"$basedir/node_modules/@openai/codex/bin/codex.js\" $args\n",
        )
        .unwrap();
        (cmd_shim, ps1_shim)
    }

    #[test]
    fn resolves_npm_windows_cmd_and_ps1_shims_to_nested_and_hoisted_platform_packages() {
        // Nested platform package (`node_modules/@openai/codex/node_modules/@openai/codex-win32-x64`)
        let dir = unique_npm_test_dir("win-nested");
        let pkg_root = write_npm_codex_package(&dir);
        let (cmd_shim, ps1_shim) = write_windows_npm_shims(&dir);
        let nested_pkg = pkg_root
            .join("node_modules")
            .join("@openai")
            .join("codex-win32-x64");
        let bin_dir = nested_pkg
            .join("vendor")
            .join("x86_64-pc-windows-msvc")
            .join("bin");
        let legacy_path_dir = nested_pkg
            .join("vendor")
            .join("x86_64-pc-windows-msvc")
            .join("path");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&legacy_path_dir).unwrap();
        fs::write(
            nested_pkg.join("package.json"),
            r#"{"name":"@openai/codex-win32-x64"}"#,
        )
        .unwrap();
        let native_bin = bin_dir.join("codex.exe");
        fs::write(&native_bin, b"stub").unwrap();

        let expected_bin = canonicalize_normalized(&native_bin).unwrap();
        let expected_root = canonicalize_normalized(&pkg_root).unwrap();
        let expected_path_dir = canonicalize_normalized(&legacy_path_dir).unwrap();

        for shim in [&cmd_shim, &ps1_shim] {
            let resolved = resolve_npm_native_target_for(shim, "windows", "x86_64").unwrap();
            assert_eq!(resolved.display_path, *shim);
            assert_eq!(resolved.executable, expected_bin);
            assert_eq!(
                resolved.managed_package_root.as_deref(),
                Some(expected_root.as_path())
            );
            assert_eq!(
                resolved.prepend_path_dir.as_deref(),
                Some(expected_path_dir.as_path())
            );
        }
        fs::remove_dir_all(dir).unwrap();

        // Hoisted sibling platform package (`node_modules/@openai/codex-win32-x64`)
        let dir = unique_npm_test_dir("win-hoisted");
        let pkg_root = write_npm_codex_package(&dir);
        let (cmd_shim, _) = write_windows_npm_shims(&dir);
        let hoisted_pkg = dir
            .join("node_modules")
            .join("@openai")
            .join("codex-win32-x64");
        let bin_dir = hoisted_pkg
            .join("vendor")
            .join("x86_64-pc-windows-msvc")
            .join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::write(
            hoisted_pkg.join("package.json"),
            r#"{"name":"@openai/codex-win32-x64"}"#,
        )
        .unwrap();
        let native_bin = bin_dir.join("codex.exe");
        fs::write(&native_bin, b"stub").unwrap();

        let resolved = resolve_npm_native_target_for(&cmd_shim, "windows", "x86_64").unwrap();
        assert_eq!(resolved.display_path, cmd_shim);
        assert_eq!(
            resolved.executable,
            canonicalize_normalized(&native_bin).unwrap()
        );
        assert_eq!(
            resolved.managed_package_root,
            canonicalize_normalized(&pkg_root)
        );
        assert_eq!(resolved.prepend_path_dir, None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn resolves_legacy_local_vendor_and_skips_missing_or_unrecognized_installs() {
        // Legacy `@openai/codex/vendor/<triple>/bin/codex.exe` fallback
        let dir = unique_npm_test_dir("legacy-vendor");
        let pkg_root = write_npm_codex_package(&dir);
        let (cmd_shim, _) = write_windows_npm_shims(&dir);
        let legacy_bin = pkg_root
            .join("vendor")
            .join("x86_64-pc-windows-msvc")
            .join("bin")
            .join("codex.exe");
        fs::create_dir_all(legacy_bin.parent().unwrap()).unwrap();
        fs::write(&legacy_bin, b"stub").unwrap();

        let resolved = resolve_npm_native_target_for(&cmd_shim, "windows", "x86_64").unwrap();
        assert_eq!(
            resolved.executable,
            canonicalize_normalized(&legacy_bin).unwrap()
        );
        assert_eq!(resolved.display_path, cmd_shim);

        // Missing platform binary -> returns None (keep original shim)
        fs::remove_file(&legacy_bin).unwrap();
        assert_eq!(
            resolve_npm_native_target_for(&cmd_shim, "windows", "x86_64"),
            None
        );

        // pnpm layout (`.modules.yaml`) -> returns None (keep original shim)
        fs::write(&legacy_bin, b"stub").unwrap();
        fs::write(
            dir.join("node_modules").join(".modules.yaml"),
            "hoisted: true\n",
        )
        .unwrap();
        assert_eq!(
            resolve_npm_native_target_for(&cmd_shim, "windows", "x86_64"),
            None
        );

        // Unrecognized native exe or volta/custom shim -> returns None
        let direct_exe = dir.join("codex.exe");
        fs::write(&direct_exe, b"MZ-native").unwrap();
        assert_eq!(
            resolve_npm_native_target_for(&direct_exe, "windows", "x86_64"),
            None
        );
        let custom_cmd = dir.join("volta-codex.cmd");
        fs::write(&custom_cmd, "@echo off\r\nvolta run codex %*\r\n").unwrap();
        assert_eq!(
            resolve_npm_native_target_for(&custom_cmd, "windows", "x86_64"),
            None
        );

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn resolves_unix_symlink_target_layout_for_macos_and_linux_musl() {
        let dir = unique_npm_test_dir("unix-layout");
        let lib_prefix = dir.join("lib");
        let pkg_root = write_npm_codex_package(&lib_prefix);
        let codex_js = pkg_root.join("bin").join("codex.js");

        // Verify symlink target path extraction works for `.../lib/node_modules/@openai/codex/bin/codex.js`
        let extracted_root = package_root_from_codex_js_path(&codex_js).unwrap();
        let verified_root =
            verify_npm_codex_package_root(&extracted_root, Some(&dir.join("bin"))).unwrap();
        assert_eq!(verified_root, canonicalize_normalized(&pkg_root).unwrap());

        // Linux musl platform package
        let linux_pkg = pkg_root
            .join("node_modules")
            .join("@openai")
            .join("codex-linux-x64");
        let linux_bin = linux_pkg
            .join("vendor")
            .join("x86_64-unknown-linux-musl")
            .join("bin")
            .join("codex");
        fs::create_dir_all(linux_bin.parent().unwrap()).unwrap();
        fs::write(
            linux_pkg.join("package.json"),
            r#"{"name":"@openai/codex-linux-x64"}"#,
        )
        .unwrap();
        fs::write(&linux_bin, b"elf-stub").unwrap();

        let fake_symlink_path = dir.join("bin").join("codex");
        let linux_target = resolve_npm_native_target_from_package_root(
            &fake_symlink_path,
            verified_root.clone(),
            "linux",
            "x86_64",
        )
        .unwrap();
        assert_eq!(linux_target.display_path, fake_symlink_path);
        assert_eq!(
            linux_target.executable,
            canonicalize_normalized(&linux_bin).unwrap()
        );

        // macOS arm64 platform package
        let mac_pkg = pkg_root
            .join("node_modules")
            .join("@openai")
            .join("codex-darwin-arm64");
        let mac_bin = mac_pkg
            .join("vendor")
            .join("aarch64-apple-darwin")
            .join("bin")
            .join("codex");
        fs::create_dir_all(mac_bin.parent().unwrap()).unwrap();
        fs::write(
            mac_pkg.join("package.json"),
            r#"{"name":"@openai/codex-darwin-arm64"}"#,
        )
        .unwrap();
        fs::write(&mac_bin, b"macho-stub").unwrap();

        let mac_target = resolve_npm_native_target_from_package_root(
            &fake_symlink_path,
            verified_root,
            "macos",
            "aarch64",
        )
        .unwrap();
        assert_eq!(mac_target.display_path, fake_symlink_path);
        assert_eq!(
            mac_target.executable,
            canonicalize_normalized(&mac_bin).unwrap()
        );

        #[cfg(unix)]
        {
            fs::create_dir_all(dir.join("bin")).unwrap();
            std::os::unix::fs::symlink(&codex_js, &fake_symlink_path).unwrap();
            let resolved_via_fs =
                resolve_npm_native_target_for(&fake_symlink_path, "linux", "x86_64").unwrap();
            assert_eq!(
                resolved_via_fs.executable,
                canonicalize_normalized(&linux_bin).unwrap()
            );
        }

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn falls_back_to_shim_when_native_binary_fails_validation() {
        let dir = unique_npm_test_dir("fallback-on-broken-native");
        let pkg_root = write_npm_codex_package(&dir);

        // Place an invalid/broken native binary in the current platform's vendor location.
        let spec = codex_platform_spec(env::consts::OS, env::consts::ARCH).unwrap();
        let mut pkg_parts = spec.platform_package.split('/');
        let scope = pkg_parts.next().unwrap();
        let name = pkg_parts.next().unwrap();
        let platform_pkg = pkg_root.join("node_modules").join(scope).join(name);
        let broken_native = platform_pkg
            .join("vendor")
            .join(spec.target_triple)
            .join("bin")
            .join(spec.binary_name);
        fs::create_dir_all(broken_native.parent().unwrap()).unwrap();
        fs::write(
            platform_pkg.join("package.json"),
            format!(r#"{{"name":"{}"}}"#, spec.platform_package),
        )
        .unwrap();
        fs::write(&broken_native, b"not-a-valid-executable").unwrap();

        // Wire the shim itself to run a working fake Codex script when invoked as fallback.
        let fallback_script = dir.join("fallback-codex.mjs");
        fs::write(
            &fallback_script,
            r#"import readline from "node:readline";
const args = process.argv.slice(2);
if (args.includes("--version")) { console.log("codex-cli 0.172.0"); process.exit(0); }
if (args[0] === "app-server" && args.includes("--help")) { console.log("Usage: codex app-server --stdio"); process.exit(0); }
const input = readline.createInterface({ input: process.stdin });
input.on("line", (line) => {
  const msg = JSON.parse(line);
  let result = {};
  if (msg.method === "account/read") result = { account: { type: "chatgpt", planType: "plus" } };
  if (msg.method === "account/rateLimits/read") result = {
    rateLimitsByLimitId: { codex: { limitId: "codex", primary: { usedPercent: 25, windowDurationMins: 300, resetsAt: 2000000000 }, secondary: null } }
  };
  if (msg.id !== undefined) process.stdout.write(JSON.stringify({ id: msg.id, result }) + "\n");
});
"#,
        )
        .unwrap();

        #[cfg(windows)]
        let shim = {
            let shim = dir.join("codex.cmd");
            fs::write(
                &shim,
                format!(
                    "@ECHO off\r\nREM \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\"\r\nnode \"{}\" %*\r\n",
                    fallback_script.display()
                ),
            )
            .unwrap();
            shim
        };

        #[cfg(not(windows))]
        let shim = {
            use std::os::unix::fs::PermissionsExt;
            let codex_js = pkg_root.join("bin").join("codex.js");
            fs::write(
                &codex_js,
                format!(
                    "#!/bin/sh\nexec node \"{}\" \"$@\"\n",
                    fallback_script.display()
                ),
            )
            .unwrap();
            let mut perms = fs::metadata(&codex_js).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&codex_js, perms).unwrap();
            let shim = dir.join("codex");
            std::os::unix::fs::symlink(&codex_js, &shim).unwrap();
            shim
        };

        // First confirm the broken native binary IS initially selected by resolution...
        let resolved = resolve_launch_target(&shim);
        assert!(resolved.is_native_override());
        assert_eq!(
            resolved.executable,
            canonicalize_normalized(&broken_native).unwrap()
        );

        // ...then confirm `resolve_and_validate_compatible_cli` and `connect` fall back to the shim!
        let (cli, chosen) = resolve_and_validate_compatible_cli(&shim).unwrap();
        assert!(!chosen.is_native_override());
        assert_eq!(chosen.executable, shim);
        assert_eq!(cli.path, shim.to_string_lossy());
        assert_eq!(cli.version, "codex-cli 0.172.0");

        let (_rpc, snapshot) = connect(&CodexAdapter, Some(&shim)).unwrap();
        assert_eq!(snapshot.windows.len(), 1);
        assert_eq!(snapshot.windows[0].remaining_percent, Some(75.0));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn native_launch_target_propagates_npm_env_vars_and_prepends_vendor_path() {
        let dir = unique_npm_test_dir("env-propagation");
        let env_log = dir.join("env.log");
        let env_log_literal = serde_json::to_string(&env_log.to_string_lossy()).unwrap();
        let script = dir.join("fake-native-codex.mjs");
        fs::write(
            &script,
            format!(
                r#"import fs from "node:fs";
import readline from "node:readline";
const args = process.argv.slice(2);
fs.appendFileSync({env_log_literal}, JSON.stringify({{
  args,
  npm: process.env.CODEX_MANAGED_BY_NPM ?? null,
  pnpm: process.env.CODEX_MANAGED_BY_PNPM ?? null,
  root: process.env.CODEX_MANAGED_PACKAGE_ROOT ?? null,
  path: process.env.PATH ?? process.env.Path ?? ""
}}) + "\n");
if (args.includes("--version")) {{ console.log("codex-cli 0.172.0"); process.exit(0); }}
if (args[0] === "app-server" && args.includes("--help")) {{ console.log("Usage: codex app-server --stdio"); process.exit(0); }}
const input = readline.createInterface({{ input: process.stdin }});
input.on("line", (line) => {{
  const msg = JSON.parse(line);
  if (msg.id !== undefined) process.stdout.write(JSON.stringify({{ id: msg.id, result: {{}} }}) + "\n");
}});
"#
            ),
        )
        .unwrap();

        #[cfg(windows)]
        let fake_native = {
            let exe = dir.join("fake-native.cmd");
            fs::write(
                &exe,
                format!("@echo off\r\nnode \"{}\" %*\r\n", script.display()),
            )
            .unwrap();
            exe
        };

        #[cfg(not(windows))]
        let fake_native = {
            use std::os::unix::fs::PermissionsExt;
            let exe = dir.join("fake-native");
            fs::write(
                &exe,
                format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", script.display()),
            )
            .unwrap();
            let mut perms = fs::metadata(&exe).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&exe, perms).unwrap();
            exe
        };

        let display_shim = dir.join("codex.cmd");
        let managed_root = dir.join("node_modules").join("@openai").join("codex");
        let vendor_path_dir = dir.join("vendor").join("triple").join("path");
        fs::create_dir_all(&vendor_path_dir).unwrap();

        let target = CodexLaunchTarget {
            display_path: display_shim.clone(),
            executable: fake_native,
            managed_package_root: Some(managed_root.clone()),
            prepend_path_dir: Some(vendor_path_dir.clone()),
        };

        let cli = validate_compatible_target(&target).unwrap();
        assert_eq!(cli.path, display_shim.to_string_lossy());
        assert_eq!(cli.version, "codex-cli 0.172.0");

        let mut rpc = RpcProcess::spawn(&target).unwrap();
        rpc.request("initialize", Some(json!({}))).unwrap();
        drop(rpc);

        let entries = fs::read_to_string(&env_log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            entries.len(),
            3,
            "expected --version, --help, and app-server"
        );
        let expected_prefix = format!(
            "{}{}",
            vendor_path_dir.display(),
            if cfg!(windows) { ";" } else { ":" }
        );
        for entry in entries {
            assert_eq!(entry["npm"].as_str(), Some("1"));
            assert!(entry["pnpm"].is_null());
            assert_eq!(
                entry["root"].as_str(),
                Some(managed_root.to_string_lossy().as_ref())
            );
            let path_val = entry["path"].as_str().unwrap();
            assert!(
                path_val.starts_with(&expected_prefix)
                    || path_val == vendor_path_dir.to_string_lossy(),
                "expected PATH to start with {expected_prefix:?}, got {path_val:?}"
            );
        }

        fs::remove_dir_all(dir).unwrap();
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
