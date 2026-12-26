use crate::provider::cli_locator::{
    build_command, output_command, resolve_executable, spawn_command, CliLocatorSpec,
};
use crate::provider::{
    CliInfo, ProviderAdapter, ProviderCommand, ProviderFailure, ProviderRunContext,
    ProviderUpdateKind,
};
use crate::statusline::ipc::StatusLineIpcServer;
use crate::statusline::StatusLineManager;
use crate::usage::{
    compare_windows, namespaced_window_id, unix_timestamp, ConnectionState, ExtraUsageStatus,
    Freshness, ProviderId, ScopeKind, UsageIssueCode, UsageWindow, UsageWindowRole,
};
use chrono::DateTime;
use quotapacer_bridge_protocol::{
    effective_claude_config_dir, ipc_endpoint, normalize_config_dir, BridgeRateLimitWindow,
    BridgeStatusLineMessage,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_OAUTH_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const ANTHROPIC_BETA_HEADER: &str = "oauth-2025-04-20";
const CLAUDE_USER_AGENT: &str = "claude-cli/2.1.332 (external, quotapacer)";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const COMMAND_WAIT_STEP: Duration = Duration::from_millis(25);
const BASE_POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);
const FRESH_LIVE_POLL_INTERVAL: Duration = Duration::from_secs(15 * 60);
const LIVE_FRESHNESS_SECONDS: i64 = 5 * 60;
const MAX_RETRY_AFTER_SECS: u64 = 24 * 60 * 60;
const BASE_RETRY_SECONDS: u64 = 15;
const MAX_RETRY_SECONDS: u64 = 15 * 60;
const MAX_RESPONSE_BODY_BYTES: u64 = 512 * 1024;
const FIVE_HOUR_MINS: i64 = 5 * 60;
const SEVEN_DAY_MINS: i64 = 7 * 24 * 60;

#[cfg(target_os = "macos")]
const MACOS_KEYCHAIN_SERVICE: &str = "Claude Code-credentials";

pub trait CredentialReader: Send + Sync {
    fn read_access_token(&self) -> Option<String>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemCredentialReader;

impl CredentialReader for SystemCredentialReader {
    fn read_access_token(&self) -> Option<String> {
        #[cfg(target_os = "macos")]
        {
            if let Some(token) = read_macos_keychain_access_token() {
                return Some(token);
            }
        }
        read_credentials_file_access_token()
    }
}

#[derive(Deserialize)]
struct CredentialsFile {
    #[serde(rename = "claudeAiOauth")]
    claude_ai_oauth: Option<ClaudeAiOauth>,
}

/// Allow-list only `accessToken`. `refreshToken` is intentionally omitted so it is never read.
#[derive(Deserialize)]
struct ClaudeAiOauth {
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
}

fn parse_access_token_from_credentials_json(contents: &str) -> Option<String> {
    let parsed: CredentialsFile = serde_json::from_str(contents).ok()?;
    parsed
        .claude_ai_oauth?
        .access_token
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

fn credentials_file_path() -> Option<PathBuf> {
    if let Some(config_dir) = env::var_os("CLAUDE_CONFIG_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(config_dir).join(".credentials.json"));
    }
    home_directory().map(|home| home.join(".claude").join(".credentials.json"))
}

fn read_credentials_file_access_token() -> Option<String> {
    let path = credentials_file_path()?;
    let contents = fs::read_to_string(path).ok()?;
    parse_access_token_from_credentials_json(&contents)
}

#[cfg(target_os = "macos")]
fn read_macos_keychain_access_token() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", MACOS_KEYCHAIN_SERVICE, "-w"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8(output.stdout).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    parse_access_token_from_credentials_json(trimmed)
}

fn home_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("USERPROFILE")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }
}

pub fn poll_interval_for_live_freshness(live_status_fresh: bool) -> Duration {
    if live_status_fresh {
        FRESH_LIVE_POLL_INTERVAL
    } else {
        BASE_POLL_INTERVAL
    }
}

#[derive(Clone)]
pub struct ClaudeAdapter {
    working_dir: PathBuf,
    endpoint_url: String,
    request_timeout: Duration,
    auth_status_timeout: Duration,
    credential_reader: Arc<dyn CredentialReader>,
    statusline: Option<StatusLineManager>,
    ipc_endpoint_override: Option<String>,
    expected_config_dir_override: Option<String>,
}

impl ClaudeAdapter {
    pub fn new(working_dir: PathBuf, statusline: Option<StatusLineManager>) -> Self {
        Self {
            working_dir,
            endpoint_url: DEFAULT_OAUTH_USAGE_URL.to_string(),
            request_timeout: REQUEST_TIMEOUT,
            auth_status_timeout: AUTH_STATUS_TIMEOUT,
            credential_reader: Arc::new(SystemCredentialReader),
            statusline,
            ipc_endpoint_override: None,
            expected_config_dir_override: None,
        }
    }

    #[cfg(test)]
    fn with_test_config(
        working_dir: PathBuf,
        endpoint_url: String,
        request_timeout: Duration,
        credential_reader: Arc<dyn CredentialReader>,
        ipc_endpoint_override: Option<String>,
        expected_config_dir_override: Option<String>,
    ) -> Self {
        Self {
            working_dir,
            endpoint_url,
            request_timeout,
            auth_status_timeout: Duration::from_secs(3),
            credential_reader,
            statusline: None,
            ipc_endpoint_override,
            expected_config_dir_override,
        }
    }

    fn effective_ipc_endpoint(&self) -> String {
        self.ipc_endpoint_override
            .clone()
            .unwrap_or_else(ipc_endpoint)
    }

    fn expected_config_dir(&self) -> String {
        if let Some(dir) = &self.expected_config_dir_override {
            return normalize_config_dir(dir);
        }
        effective_claude_config_dir()
            .map(|path| normalize_config_dir(&path.to_string_lossy()))
            .unwrap_or_default()
    }
}

impl ProviderAdapter for ClaudeAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::ClaudeCode
    }

    fn resolve_executable(&self, explicit: Option<&Path>) -> Result<PathBuf, ProviderFailure> {
        let defaults = default_install_paths();
        let spec = CliLocatorSpec {
            display_name: "Claude Code",
            binary_name: "claude",
            env_var: "CLAUDE_CLI_PATH",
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
        validate_cli(&executable, &self.working_dir)
    }

    fn run(&self, mut ctx: ProviderRunContext) {
        let mut merge_state = ClaudeMergeState::new(self.expected_config_dir());

        // Start user-scoped IPC receiver for statusLine live updates (does not touch credentials).
        let (live_tx, live_rx) = mpsc::channel::<BridgeStatusLineMessage>();
        let statusline_for_ipc = self.statusline.clone();
        let _ipc_server = match StatusLineIpcServer::start(
            self.effective_ipc_endpoint(),
            Arc::new(move |message| {
                if let Some(manager) = &statusline_for_ipc {
                    manager.record_live_received(&message.config_dir, message.observed_at);
                }
                let _ = live_tx.send(message);
            }),
        ) {
            Ok(server) => {
                if let Some(manager) = &self.statusline {
                    manager.set_ipc_issue(None);
                }
                Some(server)
            }
            Err(error) => {
                eprintln!(
                    "[QuotaPacer] statusLine live IPC disabled ({:?}): {}",
                    error.issue, error.detail
                );
                if let Some(manager) = &self.statusline {
                    manager.set_ipc_issue(Some(error.issue));
                }
                None
            }
        };

        // Principle 1 (Defense in depth): Without explicit OAuth consent, NEVER access credentials,
        // NEVER invoke `claude auth status`, and NEVER call the OAuth API. Only listen for live
        // statusLine IPC messages (statusLine-only privacy mode).
        if !ctx.oauth_consent {
            // Check the active profile only. A linked default profile cannot
            // supply usage for a different CLAUDE_CONFIG_DIR.
            let session_status = |expected: &str| {
                let linked = self.statusline.as_ref().is_some_and(|manager| {
                    manager.list_profiles().iter().any(|profile| {
                        profile.status == crate::statusline::StatusLineStatus::Connected
                            && profile.ipc_issue.is_none()
                            && normalize_config_dir(&profile.config_dir) == expected
                    })
                });
                if linked {
                    ProviderUpdateKind::WaitingForSession
                } else {
                    ProviderUpdateKind::ConsentRequired
                }
            };
            if !ctx.emit(session_status(&merge_state.expected_config_dir)) {
                return;
            }
            loop {
                while let Ok(message) = live_rx.try_recv() {
                    if let LiveApplyOutcome::EmitSnapshot(snapshot) =
                        merge_state.apply_live_message(&message, false, unix_timestamp())
                    {
                        if !ctx.emit(snapshot.into_update()) {
                            return;
                        }
                    }
                }
                match ctx.commands.recv_timeout(Duration::from_millis(100)) {
                    Ok(ProviderCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                    Ok(ProviderCommand::Refresh) if merge_state.last_live_at.is_none() => {
                        if !ctx.emit(session_status(&merge_state.expected_config_dir)) {
                            return;
                        }
                    }
                    Ok(ProviderCommand::Refresh) | Err(RecvTimeoutError::Timeout) => {}
                }
            }
        }

        let mut backoff = ExponentialJitterBackoff::default();
        let mut next_action = Instant::now();
        let mut last_oauth_instant: Option<Instant> = None;
        let mut in_rate_limit_cooldown = false;
        let mut run_auth_status_check = true;
        let mut halted_unsupported_auth = false;

        loop {
            // Drain incoming statusLine live messages first.
            let mut live_arrived = false;
            while let Ok(message) = live_rx.try_recv() {
                let now = unix_timestamp();
                match merge_state.apply_live_message(&message, true, now) {
                    LiveApplyOutcome::EmitSnapshot(snapshot) => {
                        live_arrived = true;
                        if !ctx.emit(snapshot.into_update()) {
                            return;
                        }
                    }
                    LiveApplyOutcome::Deduplicated => {
                        live_arrived = true;
                    }
                    LiveApplyOutcome::Ignored => {}
                }
            }

            // Adjust scheduled OAuth poll cadence (5m <-> 15m) based on live freshness,
            // except while obeying a 429 Retry-After cooldown.
            if !in_rate_limit_cooldown {
                if let Some(last_oauth) = last_oauth_instant {
                    let desired = last_oauth
                        + poll_interval_for_live_freshness(
                            merge_state.is_live_fresh(unix_timestamp()),
                        );
                    if (live_arrived && desired > next_action)
                        || (!live_arrived && desired < next_action)
                    {
                        next_action = desired;
                    }
                }
            }

            if halted_unsupported_auth {
                match ctx.commands.recv_timeout(Duration::from_millis(100)) {
                    Ok(ProviderCommand::Refresh) => {
                        halted_unsupported_auth = false;
                        run_auth_status_check = true;
                        backoff.reset();
                        next_action = Instant::now();
                    }
                    Ok(ProviderCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {}
                }
                continue;
            }

            if Instant::now() >= next_action {
                in_rate_limit_cooldown = false;
                if run_auth_status_check {
                    run_auth_status_check = false;
                    if let Ok(executable) = self.resolve_executable(ctx.executable_path.as_deref())
                    {
                        match probe_auth_status(
                            &executable,
                            &self.working_dir,
                            self.auth_status_timeout,
                            &ctx.commands,
                        ) {
                            AuthProbeOutcome::Proceed => {}
                            AuthProbeOutcome::Shutdown => return,
                            AuthProbeOutcome::LoginRequired(failure) => {
                                if !ctx.emit(ProviderUpdateKind::Failure(failure)) {
                                    return;
                                }
                                backoff.reset();
                                next_action = Instant::now()
                                    + poll_interval_for_live_freshness(
                                        merge_state.is_live_fresh(unix_timestamp()),
                                    );
                                continue;
                            }
                            AuthProbeOutcome::UnsupportedAuth(failure) => {
                                if !ctx.emit(ProviderUpdateKind::Failure(failure)) {
                                    return;
                                }
                                halted_unsupported_auth = true;
                                continue;
                            }
                        }
                    }
                }

                match fetch_oauth_usage(
                    &self.endpoint_url,
                    self.request_timeout,
                    self.credential_reader.as_ref(),
                ) {
                    FetchOutcome::Snapshot(snapshot) => {
                        let now = unix_timestamp();
                        let merged = merge_state.apply_oauth_snapshot(snapshot, now);
                        if !ctx.emit(merged.into_update()) {
                            return;
                        }
                        backoff.reset();
                        let completed_at = Instant::now();
                        last_oauth_instant = Some(completed_at);
                        next_action = completed_at
                            + poll_interval_for_live_freshness(merge_state.is_live_fresh(now));
                    }
                    FetchOutcome::Failure { failure, next_wait } => {
                        if !ctx.emit(ProviderUpdateKind::Failure(failure)) {
                            return;
                        }
                        let delay = match next_wait {
                            NextWait::NormalPoll => {
                                backoff.reset();
                                poll_interval_for_live_freshness(
                                    merge_state.is_live_fresh(unix_timestamp()),
                                )
                            }
                            NextWait::RetryAfter(duration) => {
                                backoff.reset();
                                in_rate_limit_cooldown = true;
                                duration
                            }
                            NextWait::Backoff => backoff.next_delay(),
                        };
                        next_action = Instant::now() + delay;
                    }
                }
            }

            let wait = next_action
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(100));
            match ctx.commands.recv_timeout(wait) {
                Ok(ProviderCommand::Refresh) => {
                    run_auth_status_check = true;
                    in_rate_limit_cooldown = false;
                    next_action = Instant::now();
                }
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
        // Add 0-20% positive jitter, capped at 15 minutes.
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

#[derive(Debug)]
struct ClaudeSnapshot {
    windows: Vec<UsageWindow>,
    extra_usage: Option<ExtraUsageStatus>,
    featured_window_id: Option<String>,
    observed_at: i64,
    warning_code: Option<UsageIssueCode>,
}

impl ClaudeSnapshot {
    fn into_update(self) -> ProviderUpdateKind {
        ProviderUpdateKind::Snapshot {
            windows: self.windows,
            fallback_active: false,
            extra_usage: self.extra_usage,
            featured_window_id: self.featured_window_id,
            observed_at: self.observed_at,
            warning_code: self.warning_code,
            warning: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WindowSource {
    OAuth,
    StatusLine,
}

#[derive(Clone, Debug)]
struct TrackedWindow {
    window: UsageWindow,
    source: WindowSource,
    source_observed_at: i64,
}

#[derive(Debug)]
enum LiveApplyOutcome {
    EmitSnapshot(ClaudeSnapshot),
    Deduplicated,
    Ignored,
}

struct ClaudeMergeState {
    expected_config_dir: String,
    five_hour: Option<TrackedWindow>,
    seven_day: Option<TrackedWindow>,
    model_windows: Vec<UsageWindow>,
    extra_usage: Option<ExtraUsageStatus>,
    last_oauth_at: Option<i64>,
    last_live_at: Option<i64>,
}

impl ClaudeMergeState {
    fn new(expected_config_dir: String) -> Self {
        Self {
            expected_config_dir,
            five_hour: None,
            seven_day: None,
            model_windows: Vec::new(),
            extra_usage: None,
            last_oauth_at: None,
            last_live_at: None,
        }
    }

    fn is_live_fresh(&self, now: i64) -> bool {
        self.last_live_at
            .is_some_and(|ts| now >= ts && now - ts <= LIVE_FRESHNESS_SECONDS)
    }

    fn apply_live_message(
        &mut self,
        message: &BridgeStatusLineMessage,
        oauth_consented: bool,
        now: i64,
    ) -> LiveApplyOutcome {
        if !message.validate() {
            return LiveApplyOutcome::Ignored;
        }
        if !self.expected_config_dir.is_empty()
            && normalize_config_dir(&message.config_dir) != self.expected_config_dir
        {
            return LiveApplyOutcome::Ignored;
        }

        let observed_at = message.observed_at.min(now.saturating_add(60));
        let freshness = if !oauth_consented || self.last_oauth_at.is_none() {
            Freshness::SessionReported
        } else {
            Freshness::Confirmed
        };

        let mut changed = false;
        if let Some(bucket) = &message.five_hour {
            changed |= merge_live_slot(
                &mut self.five_hour,
                bucket,
                "five_hour",
                FIVE_HOUR_MINS,
                observed_at,
                freshness,
            );
        }
        if let Some(bucket) = &message.seven_day {
            changed |= merge_live_slot(
                &mut self.seven_day,
                bucket,
                "seven_day",
                SEVEN_DAY_MINS,
                observed_at,
                freshness,
            );
        }

        self.last_live_at = Some(self.last_live_at.map_or(now, |prev| prev.max(now)));
        if changed {
            LiveApplyOutcome::EmitSnapshot(self.build_snapshot(oauth_consented, now))
        } else {
            LiveApplyOutcome::Deduplicated
        }
    }

    fn apply_oauth_snapshot(&mut self, snapshot: ClaudeSnapshot, now: i64) -> ClaudeSnapshot {
        let oauth_observed_at = snapshot.observed_at;
        let mut next_models = Vec::new();
        for window in snapshot.windows {
            match window.id.as_str() {
                "claude_code/five_hour" => {
                    merge_oauth_slot(&mut self.five_hour, window, oauth_observed_at, now);
                }
                "claude_code/seven_day" => {
                    merge_oauth_slot(&mut self.seven_day, window, oauth_observed_at, now);
                }
                _ => next_models.push(window),
            }
        }
        self.model_windows = next_models;
        self.extra_usage = snapshot.extra_usage;
        self.last_oauth_at = Some(oauth_observed_at);
        self.build_snapshot(true, now)
    }

    fn build_snapshot(&self, oauth_consented: bool, now: i64) -> ClaudeSnapshot {
        let mut windows = Vec::new();
        if let Some(tracked) = &self.five_hour {
            windows.push(tracked.window.clone());
        }
        if let Some(tracked) = &self.seven_day {
            windows.push(tracked.window.clone());
        }
        windows.extend(self.model_windows.iter().cloned());
        windows.sort_by(compare_windows);
        let featured_window_id = windows
            .iter()
            .find(|window| window.id == "claude_code/five_hour")
            .or_else(|| windows.first())
            .map(|window| window.id.clone());
        ClaudeSnapshot {
            windows,
            extra_usage: self.extra_usage,
            featured_window_id,
            observed_at: now,
            warning_code: (!oauth_consented).then_some(UsageIssueCode::OAuthConsentRequired),
        }
    }
}

fn same_live_window_values(existing: &UsageWindow, incoming: &BridgeRateLimitWindow) -> bool {
    existing.resets_at == incoming.resets_at
        && existing
            .used_percent
            .is_some_and(|used| (used - incoming.used_percentage).abs() <= 1e-6)
}

fn merge_live_slot(
    slot: &mut Option<TrackedWindow>,
    incoming: &BridgeRateLimitWindow,
    local_id: &str,
    duration_mins: i64,
    observed_at: i64,
    freshness: Freshness,
) -> bool {
    if let Some(existing) = slot.as_mut() {
        if observed_at < existing.source_observed_at {
            return false;
        }
        if same_live_window_values(&existing.window, incoming) {
            existing.source_observed_at = observed_at;
            return false;
        }
    }
    let used = incoming.used_percentage.clamp(0.0, 100.0);
    let remaining = (100.0 - used).clamp(0.0, 100.0);
    *slot = Some(TrackedWindow {
        window: UsageWindow {
            id: namespaced_window_id(ProviderId::ClaudeCode, local_id),
            provider: ProviderId::ClaudeCode,
            scope: ScopeKind::Account,
            scope_label: None,
            role: UsageWindowRole::Regular,
            used_percent: Some(used),
            remaining_percent: Some(remaining),
            window_duration_mins: Some(duration_mins),
            resets_at: incoming.resets_at.filter(|ts| *ts > 0),
            freshness,
            observed_at: Some(observed_at),
        },
        source: WindowSource::StatusLine,
        source_observed_at: observed_at,
    });
    true
}

fn merge_oauth_slot(
    slot: &mut Option<TrackedWindow>,
    window: UsageWindow,
    oauth_observed_at: i64,
    now: i64,
) {
    if let Some(existing) = slot.as_ref() {
        let live_still_fresh = existing.source == WindowSource::StatusLine
            && now >= existing.source_observed_at
            && now - existing.source_observed_at <= LIVE_FRESHNESS_SECONDS;
        if live_still_fresh && existing.source_observed_at > oauth_observed_at {
            // Newest-wins: keep fresher live value rather than overwriting with late OAuth response.
            return;
        }
    }
    *slot = Some(TrackedWindow {
        window,
        source: WindowSource::OAuth,
        source_observed_at: oauth_observed_at,
    });
}

#[derive(Debug)]
enum NextWait {
    NormalPoll,
    RetryAfter(Duration),
    Backoff,
}

#[derive(Debug)]
enum FetchOutcome {
    Snapshot(ClaudeSnapshot),
    Failure {
        failure: ProviderFailure,
        next_wait: NextWait,
    },
}

#[derive(Debug, Eq, PartialEq)]
enum AuthProbeOutcome {
    Proceed,
    LoginRequired(ProviderFailure),
    UnsupportedAuth(ProviderFailure),
    Shutdown,
}

/// Allow-list only login state and auth method from `claude auth status --json`.
/// Email, organization, and account identifiers are intentionally never defined or read.
#[derive(Deserialize)]
struct RawAuthStatus {
    #[serde(alias = "loggedIn")]
    logged_in: Option<bool>,
    #[serde(alias = "authMethod")]
    auth_method: Option<String>,
}

fn default_install_paths() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        home_directory()
            .map(|home| vec![home.join(".local").join("bin").join("claude.exe")])
            .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        home_directory()
            .map(|home| vec![home.join(".local").join("bin").join("claude")])
            .unwrap_or_default()
    }
}

fn effective_working_dir(preferred: &Path) -> PathBuf {
    if !preferred.as_os_str().is_empty() && fs::create_dir_all(preferred).is_ok() {
        preferred.to_path_buf()
    } else {
        env::temp_dir()
    }
}

fn validate_cli(executable: &Path, working_dir: &Path) -> Result<CliInfo, String> {
    let mut command = build_command(executable, &["--version"]);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .current_dir(effective_working_dir(working_dir));
    let output = output_command(&mut command, "claude --version")
        .map_err(|_| "Claude Code CLI를 실행할 수 없습니다.".to_string())?;
    if !output.status.success() {
        return Err("Claude Code CLI 버전을 확인할 수 없습니다.".to_string());
    }
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(CliInfo {
        path: executable.to_string_lossy().into_owned(),
        version,
        meets_recommended_version: true,
        app_server_supported: false,
    })
}

enum CommandOutcome {
    Exited { status: ExitStatus, stdout: Vec<u8> },
    TimedOut,
    Shutdown,
}

fn probe_auth_status(
    executable: &Path,
    working_dir: &Path,
    timeout: Duration,
    commands: &Receiver<ProviderCommand>,
) -> AuthProbeOutcome {
    let Ok(outcome) = run_command_with_timeout(
        executable,
        &["auth", "status", "--json"],
        working_dir,
        timeout,
        commands,
    ) else {
        return AuthProbeOutcome::Proceed;
    };

    match outcome {
        CommandOutcome::Shutdown => AuthProbeOutcome::Shutdown,
        CommandOutcome::TimedOut => AuthProbeOutcome::Proceed,
        CommandOutcome::Exited { status, stdout } => {
            if !status.success() {
                return AuthProbeOutcome::Proceed;
            }
            classify_auth_status_json(&stdout)
        }
    }
}

fn classify_auth_status_json(stdout: &[u8]) -> AuthProbeOutcome {
    let Ok(status) = serde_json::from_slice::<RawAuthStatus>(stdout) else {
        return AuthProbeOutcome::Proceed;
    };
    if status.logged_in == Some(false) {
        return AuthProbeOutcome::LoginRequired(ProviderFailure {
            connection: ConnectionState::LoginRequired,
            issue_code: UsageIssueCode::LoginRequired,
            message: "터미널에서 `claude`로 로그인해 주세요.".to_string(),
        });
    }
    if let Some(method) = status.auth_method.as_deref() {
        if is_api_key_auth_method(method) {
            return AuthProbeOutcome::UnsupportedAuth(ProviderFailure {
                connection: ConnectionState::UnsupportedAuth,
                issue_code: UsageIssueCode::ApiKeyAuthUnsupported,
                message: "Claude 계정 로그인(OAuth)이 필요합니다. API 키 인증은 사용량 조회를 지원하지 않습니다.".to_string(),
            });
        }
    }
    AuthProbeOutcome::Proceed
}

fn is_api_key_auth_method(method: &str) -> bool {
    let normalized = method.trim().to_ascii_lowercase();
    normalized.contains("api_key")
        || normalized.contains("apikey")
        || normalized.contains("api-key")
        || normalized == "api"
}

fn run_command_with_timeout(
    executable: &Path,
    arguments: &[&str],
    working_dir: &Path,
    timeout: Duration,
    commands: &Receiver<ProviderCommand>,
) -> Result<CommandOutcome, std::io::Error> {
    let mut command = build_command(executable, arguments);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .current_dir(effective_working_dir(working_dir));

    let mut child = spawn_command(&mut command, "claude auth status")?;
    let mut stdout_pipe = child.stdout.take();
    let stdout_handle = thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stdout_pipe.take() {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });

    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = stdout_handle.join().unwrap_or_default();
                return Ok(CommandOutcome::Exited { status, stdout });
            }
            Ok(None) => {}
            Err(error) => {
                kill_process_tree(&mut child);
                let _ = stdout_handle.join();
                return Err(error);
            }
        }

        match commands.try_recv() {
            Ok(ProviderCommand::Shutdown) | Err(TryRecvError::Disconnected) => {
                kill_process_tree(&mut child);
                let _ = stdout_handle.join();
                return Ok(CommandOutcome::Shutdown);
            }
            Ok(ProviderCommand::Refresh) | Err(TryRecvError::Empty) => {}
        }

        if started.elapsed() >= timeout {
            kill_process_tree(&mut child);
            let _ = stdout_handle.join();
            return Ok(CommandOutcome::TimedOut);
        }

        thread::sleep(COMMAND_WAIT_STEP);
    }
}

fn kill_process_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let pid = child.id().to_string();
        let mut taskkill = std::process::Command::new("taskkill");
        taskkill
            .args(["/PID", &pid, "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let _ = taskkill.status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn fetch_oauth_usage(
    endpoint_url: &str,
    timeout: Duration,
    credential_reader: &dyn CredentialReader,
) -> FetchOutcome {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(0)
        .build();
    let agent = ureq::Agent::new_with_config(config);

    // Capture observation timestamp when initiating the request so fresher live updates
    // arriving while the HTTP call is in flight are never overwritten by a late OAuth response.
    let request_observed_at = unix_timestamp();

    // Principle 2 & 3: Read token fresh right before request, send only to the fixed endpoint with
    // redirects disabled, and drop both token and Authorization header immediately after the call.
    let response_result = {
        let Some(access_token) = credential_reader.read_access_token() else {
            return FetchOutcome::Failure {
                failure: ProviderFailure {
                    connection: ConnectionState::LoginRequired,
                    issue_code: UsageIssueCode::LoginRequired,
                    message: "Claude 로그인 토큰을 찾을 수 없습니다. 터미널에서 `claude`로 로그인해 주세요."
                        .to_string(),
                },
                next_wait: NextWait::NormalPoll,
            };
        };
        let auth_header = format!("Bearer {access_token}");
        drop(access_token);
        let result = agent
            .get(endpoint_url)
            .header("Authorization", &auth_header)
            .header("anthropic-beta", ANTHROPIC_BETA_HEADER)
            .header("User-Agent", CLAUDE_USER_AGENT)
            .call();
        drop(auth_header);
        result
    };

    let mut response = match response_result {
        Ok(response) => response,
        Err(ureq::Error::Timeout(_)) => {
            return FetchOutcome::Failure {
                failure: ProviderFailure {
                    connection: ConnectionState::Error,
                    issue_code: UsageIssueCode::Timeout,
                    message: "Claude 사용량 조회 시간이 초과되었습니다.".to_string(),
                },
                next_wait: NextWait::Backoff,
            };
        }
        Err(_) => {
            return FetchOutcome::Failure {
                failure: ProviderFailure {
                    connection: ConnectionState::Error,
                    issue_code: UsageIssueCode::QueryFailed,
                    message: "Claude 사용량 API에 연결할 수 없습니다.".to_string(),
                },
                next_wait: NextWait::Backoff,
            };
        }
    };

    let status = response.status().as_u16();
    match status {
        200 => {
            let Ok(body) = response
                .body_mut()
                .with_config()
                .limit(MAX_RESPONSE_BODY_BYTES)
                .read_to_string()
            else {
                return FetchOutcome::Failure {
                    failure: ProviderFailure {
                        connection: ConnectionState::Error,
                        issue_code: UsageIssueCode::ParseError,
                        message: "Claude 사용량 응답을 읽을 수 없습니다.".to_string(),
                    },
                    next_wait: NextWait::Backoff,
                };
            };
            match parse_oauth_usage_response(&body, request_observed_at) {
                Ok(snapshot) => FetchOutcome::Snapshot(snapshot),
                Err(()) => FetchOutcome::Failure {
                    failure: ProviderFailure {
                        connection: ConnectionState::Error,
                        issue_code: UsageIssueCode::ParseError,
                        message: "Claude 사용량 응답을 해석할 수 없습니다.".to_string(),
                    },
                    next_wait: NextWait::Backoff,
                },
            }
        }
        401 => FetchOutcome::Failure {
            failure: ProviderFailure {
                connection: ConnectionState::Stale,
                issue_code: UsageIssueCode::TokenRefreshOnNextRun,
                message: "Claude 인증 토큰이 만료되었습니다. 다음 Claude 실행 때 갱신됩니다."
                    .to_string(),
            },
            next_wait: NextWait::NormalPoll,
        },
        403 => {
            // Inspect body in memory only for missing scope classification; never store or emit it.
            let body = response
                .body_mut()
                .with_config()
                .limit(64 * 1024)
                .read_to_string()
                .unwrap_or_default();
            let insufficient_scope = body_indicates_insufficient_scope(&body);
            drop(body);
            if insufficient_scope {
                FetchOutcome::Failure {
                    failure: ProviderFailure {
                        connection: ConnectionState::Stale,
                        issue_code: UsageIssueCode::InsufficientScope,
                        message:
                            "Claude 토큰에 사용량 조회 권한(scope)이 없습니다. 다시 로그인해 주세요."
                                .to_string(),
                    },
                    next_wait: NextWait::NormalPoll,
                }
            } else {
                FetchOutcome::Failure {
                    failure: ProviderFailure {
                        connection: ConnectionState::Stale,
                        issue_code: UsageIssueCode::TokenRefreshOnNextRun,
                        message:
                            "Claude 인증 토큰 갱신이 필요합니다. 다음 Claude 실행 때 갱신됩니다."
                                .to_string(),
                    },
                    next_wait: NextWait::NormalPoll,
                }
            }
        }
        429 => {
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| parse_retry_after(value, unix_timestamp()));
            let next_wait = match retry_after {
                Some(duration) => NextWait::RetryAfter(duration),
                None => NextWait::Backoff,
            };
            FetchOutcome::Failure {
                failure: ProviderFailure {
                    connection: ConnectionState::Error,
                    issue_code: UsageIssueCode::RateLimited,
                    message:
                        "Anthropic 사용량 API 요청 한도에 도달했습니다. 잠시 후 다시 조회합니다."
                            .to_string(),
                },
                next_wait,
            }
        }
        500..=599 => FetchOutcome::Failure {
            failure: ProviderFailure {
                connection: ConnectionState::Error,
                issue_code: UsageIssueCode::QueryFailed,
                message: "Anthropic 사용량 API가 일시적으로 응답하지 않습니다.".to_string(),
            },
            next_wait: NextWait::Backoff,
        },
        _ => FetchOutcome::Failure {
            failure: ProviderFailure {
                connection: ConnectionState::Error,
                issue_code: UsageIssueCode::QueryFailed,
                message: "Claude 사용량을 조회하지 못했습니다.".to_string(),
            },
            next_wait: NextWait::Backoff,
        },
    }
}

fn body_indicates_insufficient_scope(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("scope") || lower.contains("insufficient_permission")
}

fn parse_retry_after(header_value: &str, now_unix: i64) -> Option<Duration> {
    let trimmed = header_value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(seconds) = trimmed.parse::<u64>() {
        return Some(Duration::from_secs(seconds.clamp(1, MAX_RETRY_AFTER_SECS)));
    }
    if let Ok(datetime) = DateTime::parse_from_rfc2822(trimmed) {
        let delta = (datetime.timestamp() - now_unix).max(1) as u64;
        return Some(Duration::from_secs(delta.min(MAX_RETRY_AFTER_SECS)));
    }
    None
}

/// Principle 5: Allow-list only the known usage fields from `/api/oauth/usage`.
/// Unknown experimental codename keys are silently ignored by serde.
#[derive(Deserialize)]
struct RawOAuthUsageResponse {
    five_hour: Option<Value>,
    seven_day: Option<Value>,
    limits: Option<Value>,
    extra_usage: Option<Value>,
    spend: Option<Value>,
}

#[derive(Deserialize)]
struct RawPrimaryWindow {
    utilization: Option<f64>,
    resets_at: Option<String>,
}

#[derive(Deserialize)]
struct RawLimitEntry {
    group: Option<String>,
    percent: Option<f64>,
    utilization: Option<f64>,
    resets_at: Option<String>,
    scope: Option<RawLimitScope>,
}

#[derive(Deserialize)]
struct RawLimitScope {
    model: Option<String>,
    #[serde(alias = "displayName")]
    display_name: Option<String>,
    label: Option<String>,
}

/// Allow-list only boolean flags; never read amounts, currency, or credit limits.
#[derive(Deserialize)]
struct RawExtraUsage {
    #[serde(default)]
    is_enabled: bool,
    #[serde(default)]
    spend_limit_reached: bool,
}

#[derive(Deserialize)]
struct RawSpend {
    #[serde(default)]
    enabled: bool,
}

fn parse_oauth_usage_response(body: &str, observed_at: i64) -> Result<ClaudeSnapshot, ()> {
    let raw: RawOAuthUsageResponse = serde_json::from_str(body).map_err(|_| ())?;
    let mut windows = Vec::new();
    let mut seen_ids = HashSet::new();

    let mut has_five_hour = false;
    if let Some(window) = raw
        .five_hour
        .and_then(|value| parse_primary_window(value, "five_hour", FIVE_HOUR_MINS, observed_at))
    {
        has_five_hour = true;
        seen_ids.insert(window.id.clone());
        windows.push(window);
    }

    let mut has_seven_day = false;
    if let Some(window) = raw
        .seven_day
        .and_then(|value| parse_primary_window(value, "seven_day", SEVEN_DAY_MINS, observed_at))
    {
        has_seven_day = true;
        seen_ids.insert(window.id.clone());
        windows.push(window);
    }

    if let Some(Value::Array(items)) = raw.limits {
        for item in items {
            if let Some(window) = parse_model_weekly_limit(item, observed_at) {
                if seen_ids.insert(window.id.clone()) {
                    windows.push(window);
                }
            }
        }
    }

    let extra_usage_raw = raw
        .extra_usage
        .and_then(|value| serde_json::from_value::<RawExtraUsage>(value).ok());
    let spend_raw = raw
        .spend
        .and_then(|value| serde_json::from_value::<RawSpend>(value).ok());

    let extra_usage = if extra_usage_raw
        .as_ref()
        .is_some_and(|extra| extra.spend_limit_reached)
    {
        Some(ExtraUsageStatus::LimitReached)
    } else if extra_usage_raw
        .as_ref()
        .is_some_and(|extra| extra.is_enabled)
    {
        Some(ExtraUsageStatus::Active)
    } else if !has_five_hour
        && !has_seven_day
        && spend_raw.as_ref().is_some_and(|spend| spend.enabled)
    {
        Some(ExtraUsageStatus::SpendManaged)
    } else {
        None
    };

    windows.sort_by(compare_windows);
    let featured_window_id = windows
        .iter()
        .find(|window| window.id == "claude_code/five_hour")
        .or_else(|| windows.first())
        .map(|window| window.id.clone());

    Ok(ClaudeSnapshot {
        windows,
        extra_usage,
        featured_window_id,
        observed_at,
        warning_code: None,
    })
}

fn parse_primary_window(
    value: Value,
    local_id: &str,
    duration_mins: i64,
    observed_at: i64,
) -> Option<UsageWindow> {
    let raw: RawPrimaryWindow = serde_json::from_value(value).ok()?;
    let used = raw
        .utilization
        .filter(|value| value.is_finite())?
        .clamp(0.0, 100.0);
    let remaining = (100.0 - used).clamp(0.0, 100.0);
    let resets_at = raw.resets_at.as_deref().and_then(parse_rfc3339_timestamp);

    Some(UsageWindow {
        id: namespaced_window_id(ProviderId::ClaudeCode, local_id),
        provider: ProviderId::ClaudeCode,
        scope: ScopeKind::Account,
        scope_label: None,
        role: UsageWindowRole::Regular,
        used_percent: Some(used),
        remaining_percent: Some(remaining),
        window_duration_mins: Some(duration_mins),
        resets_at,
        freshness: Freshness::Confirmed,
        observed_at: Some(observed_at),
    })
}

fn parse_model_weekly_limit(value: Value, observed_at: i64) -> Option<UsageWindow> {
    let entry: RawLimitEntry = serde_json::from_value(value).ok()?;
    if entry.group.as_deref().map(str::trim) != Some("weekly") {
        return None;
    }
    let scope = entry.scope?;
    let raw_model = scope
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())?;
    let slug = slugify_model(raw_model);
    if slug.is_empty() {
        return None;
    }
    let used = entry
        .percent
        .or(entry.utilization)
        .filter(|value| value.is_finite())?
        .clamp(0.0, 100.0);
    let remaining = (100.0 - used).clamp(0.0, 100.0);
    let resets_at = entry.resets_at.as_deref().and_then(parse_rfc3339_timestamp);
    let explicit_label = scope
        .display_name
        .or(scope.label)
        .map(|label| label.trim().to_string())
        .filter(|label| !label.is_empty());
    let scope_label = explicit_label.unwrap_or_else(|| format_model_display_name(raw_model));

    Some(UsageWindow {
        id: namespaced_window_id(ProviderId::ClaudeCode, &format!("weekly:{slug}")),
        provider: ProviderId::ClaudeCode,
        scope: ScopeKind::Model,
        scope_label: Some(scope_label),
        role: UsageWindowRole::Regular,
        used_percent: Some(used),
        remaining_percent: Some(remaining),
        window_duration_mins: Some(SEVEN_DAY_MINS),
        resets_at,
        freshness: Freshness::Confirmed,
        observed_at: Some(observed_at),
    })
}

fn slugify_model(raw: &str) -> String {
    let mut slug = String::new();
    let mut previous_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            previous_dash = false;
        } else if !previous_dash && !slug.is_empty() {
            slug.push('-');
            previous_dash = true;
        }
    }
    slug.trim_matches('-').to_string()
}

fn format_model_display_name(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("opus") {
        return "Opus".to_string();
    }
    if lower.contains("sonnet") {
        return "Sonnet".to_string();
    }
    if lower.contains("haiku") {
        return "Haiku".to_string();
    }
    let trimmed = raw.trim();
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn parse_rfc3339_timestamp(value: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(value.trim())
        .ok()
        .map(|datetime| datetime.timestamp())
        .filter(|timestamp| *timestamp > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProviderUpdate;
    use crate::usage::ProviderUsageState;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    const TEST_OBSERVED_AT: i64 = 1_764_385_200;

    struct CountingCredentialReader {
        token: Option<String>,
        reads: Arc<AtomicUsize>,
    }

    impl CountingCredentialReader {
        fn new(token: Option<&str>) -> (Arc<Self>, Arc<AtomicUsize>) {
            let reads = Arc::new(AtomicUsize::new(0));
            let reader = Arc::new(Self {
                token: token.map(str::to_string),
                reads: reads.clone(),
            });
            (reader, reads)
        }
    }

    impl CredentialReader for CountingCredentialReader {
        fn read_access_token(&self) -> Option<String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.token.clone()
        }
    }

    struct FakeServerResponse {
        status_line: &'static str,
        headers: Vec<(&'static str, &'static str)>,
        body: String,
        delay: Duration,
    }

    fn spawn_single_response_server(
        response: FakeServerResponse,
    ) -> (String, mpsc::Receiver<Vec<String>>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (req_tx, req_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut lines = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
                    if trimmed.is_empty() {
                        break;
                    }
                    lines.push(trimmed);
                }
                let _ = req_tx.send(lines);
                if !response.delay.is_zero() {
                    thread::sleep(response.delay);
                }
                let mut raw = format!("HTTP/1.1 {}\r\n", response.status_line);
                for (name, value) in &response.headers {
                    raw.push_str(&format!("{name}: {value}\r\n"));
                }
                raw.push_str(&format!(
                    "Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response.body.len(),
                    response.body
                ));
                let _ = stream.write_all(raw.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://{addr}/api/oauth/usage"), req_rx, handle)
    }

    fn unique_test_dir(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "quota-pacer-claude-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_fake_claude_cli(dir: &Path, version: &str, auth_json: &str) -> PathBuf {
        let script_path = dir.join("fake-claude.js");
        let version_literal = serde_json::to_string(version).unwrap();
        let auth_literal = serde_json::to_string(auth_json).unwrap();
        let script = format!(
            r#"const args = process.argv.slice(2);
if (args.includes("--version")) {{
  process.stdout.write({version_literal} + "\n");
  process.exit(0);
}}
if (args[0] === "auth" && args[1] === "status") {{
  process.stdout.write({auth_literal});
  process.exit(0);
}}
process.exit(1);
"#
        );
        fs::write(&script_path, script).unwrap();

        #[cfg(windows)]
        {
            let wrapper = dir.join("fake-claude.cmd");
            fs::write(
                &wrapper,
                format!("@echo off\r\nnode \"{}\" %*\r\n", script_path.display()),
            )
            .unwrap();
            wrapper
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let wrapper = dir.join("fake-claude.sh");
            fs::write(
                &wrapper,
                format!(
                    "#!/bin/sh\nexec node \"{}\" \"$@\"\n",
                    script_path.display()
                ),
            )
            .unwrap();
            let mut perms = fs::metadata(&wrapper).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&wrapper, perms).unwrap();
            wrapper
        }
    }

    #[test]
    fn parses_phase0_fixture_leniently_and_ignores_unknown_codename_fields() {
        let fixture = include_str!("../../fixtures/claude-oauth-usage.json");
        let snapshot = parse_oauth_usage_response(fixture, TEST_OBSERVED_AT).unwrap();

        assert_eq!(snapshot.windows.len(), 2);
        assert_eq!(snapshot.windows[0].id, "claude_code/five_hour");
        assert_eq!(snapshot.windows[0].scope, ScopeKind::Account);
        assert_eq!(snapshot.windows[0].used_percent, Some(30.0));
        assert_eq!(snapshot.windows[0].remaining_percent, Some(70.0));
        assert_eq!(snapshot.windows[0].window_duration_mins, Some(300));
        assert!(snapshot.windows[0].resets_at.is_some());

        assert_eq!(snapshot.windows[1].id, "claude_code/seven_day");
        assert_eq!(snapshot.windows[1].scope, ScopeKind::Account);
        assert_eq!(snapshot.windows[1].used_percent, Some(29.0));
        assert_eq!(snapshot.windows[1].remaining_percent, Some(71.0));
        assert_eq!(snapshot.windows[1].window_duration_mins, Some(10080));
        assert_eq!(snapshot.extra_usage, None);
        assert_eq!(
            snapshot.featured_window_id.as_deref(),
            Some("claude_code/five_hour")
        );
    }

    #[test]
    fn parses_model_scoped_weekly_windows_and_drops_malformed_individual_entries() {
        let payload = r#"{
            "five_hour": "broken-window-should-be-dropped",
            "seven_day": { "utilization": 42.5, "resets_at": "2026-12-02T21:00:00Z" },
            "limits": [
                { "kind": "weekly_all", "group": "weekly", "percent": 42, "scope": null },
                {
                    "kind": "weekly_model",
                    "group": "weekly",
                    "percent": 65,
                    "resets_at": "2026-12-02T21:00:00Z",
                    "scope": { "model": "claude-opus-4-6" }
                },
                {
                    "kind": "weekly_model",
                    "group": "weekly",
                    "percent": "not-a-number",
                    "scope": { "model": "claude-sonnet-4-6" }
                }
            ],
            "extra_usage": {
                "is_enabled": true,
                "monthly_limit": 5000,
                "used_credits": 1200,
                "currency": "USD",
                "spend_limit_reached": false
            }
        }"#;
        let snapshot = parse_oauth_usage_response(payload, TEST_OBSERVED_AT).unwrap();

        assert_eq!(snapshot.windows.len(), 2);
        let seven_day = snapshot
            .windows
            .iter()
            .find(|window| window.id == "claude_code/seven_day")
            .unwrap();
        assert_eq!(seven_day.scope, ScopeKind::Account);
        assert_eq!(seven_day.used_percent, Some(42.5));

        let opus = snapshot
            .windows
            .iter()
            .find(|window| window.id == "claude_code/weekly:claude-opus-4-6")
            .unwrap();
        assert_eq!(opus.scope, ScopeKind::Model);
        assert_eq!(opus.scope_label.as_deref(), Some("Opus"));
        assert_eq!(opus.used_percent, Some(65.0));
        assert_eq!(opus.remaining_percent, Some(35.0));
        assert_eq!(opus.window_duration_mins, Some(10080));
        assert_eq!(snapshot.extra_usage, Some(ExtraUsageStatus::Active));
    }

    #[test]
    fn classifies_limit_reached_and_spend_managed_badges_correctly() {
        let limit_reached_json = r#"{
            "five_hour": { "utilization": 100.0, "resets_at": "2026-11-29T04:20:00Z" },
            "extra_usage": { "is_enabled": true, "spend_limit_reached": true }
        }"#;
        let reached = parse_oauth_usage_response(limit_reached_json, TEST_OBSERVED_AT).unwrap();
        assert_eq!(reached.extra_usage, Some(ExtraUsageStatus::LimitReached));

        let spend_managed_json = r#"{
            "five_hour": null,
            "seven_day": null,
            "extra_usage": { "is_enabled": false, "spend_limit_reached": false },
            "spend": { "enabled": true, "used": { "amount_minor": 1234, "currency": "USD" } }
        }"#;
        let spend_managed =
            parse_oauth_usage_response(spend_managed_json, TEST_OBSERVED_AT).unwrap();
        assert!(spend_managed.windows.is_empty());
        assert_eq!(
            spend_managed.extra_usage,
            Some(ExtraUsageStatus::SpendManaged)
        );
        let state = ProviderUsageState::successful(
            ProviderId::ClaudeCode,
            spend_managed.windows,
            false,
            spend_managed.extra_usage,
            spend_managed.featured_window_id,
            TEST_OBSERVED_AT,
            None,
            None,
        );
        assert_eq!(state.connection, ConnectionState::Ready);
        assert_eq!(state.extra_usage, Some(ExtraUsageStatus::SpendManaged));
    }

    #[test]
    fn oauth_http_200_sends_exact_headers_and_reads_token_fresh() {
        let fixture = include_str!("../../fixtures/claude-oauth-usage.json").to_string();
        let (url, req_rx, server) = spawn_single_response_server(FakeServerResponse {
            status_line: "200 OK",
            headers: vec![("Content-Type", "application/json")],
            body: fixture,
            delay: Duration::ZERO,
        });
        let secret_token = "sk-ant-oat01-TEST-SECRET-TOKEN";
        let (reader, reads) = CountingCredentialReader::new(Some(secret_token));

        let outcome = fetch_oauth_usage(&url, Duration::from_secs(5), reader.as_ref());
        let request_lines = req_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        server.join().unwrap();

        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert!(request_lines.iter().any(|line| line
            == &format!("Authorization: Bearer {secret_token}")
            || line.eq_ignore_ascii_case(&format!("authorization: bearer {secret_token}"))));
        assert!(request_lines
            .iter()
            .any(|line| line.eq_ignore_ascii_case("anthropic-beta: oauth-2025-04-20")));
        assert!(request_lines
            .iter()
            .any(|line| line.eq_ignore_ascii_case(&format!("user-agent: {CLAUDE_USER_AGENT}"))));

        match outcome {
            FetchOutcome::Snapshot(snapshot) => {
                assert_eq!(snapshot.windows.len(), 2);
                let serialized = serde_json::to_string(&snapshot.windows).unwrap();
                assert!(!serialized.contains(secret_token));
            }
            other => panic!("expected Snapshot, got {other:?}"),
        }
    }

    #[test]
    fn handles_401_403_429_500_non_json_and_timeout_without_leaking_token_or_body() {
        let secret_token = "sk-ant-oat01-NEVER-LEAK-THIS";

        // 401 -> Stale + TokenRefreshOnNextRun
        let (url, _, server) = spawn_single_response_server(FakeServerResponse {
            status_line: "401 Unauthorized",
            headers: vec![],
            body: r#"{"error":"RAW_SECRET_401"}"#.to_string(),
            delay: Duration::ZERO,
        });
        let (reader, _) = CountingCredentialReader::new(Some(secret_token));
        match fetch_oauth_usage(&url, Duration::from_secs(5), reader.as_ref()) {
            FetchOutcome::Failure { failure, next_wait } => {
                assert_eq!(failure.connection, ConnectionState::Stale);
                assert_eq!(failure.issue_code, UsageIssueCode::TokenRefreshOnNextRun);
                assert!(!failure.message.contains(secret_token));
                assert!(!failure.message.contains("RAW_SECRET_401"));
                assert!(matches!(next_wait, NextWait::NormalPoll));
            }
            other => panic!("expected 401 failure, got {other:?}"),
        }
        server.join().unwrap();

        // 403 insufficient scope -> Stale + InsufficientScope without body leak
        let (url, _, server) = spawn_single_response_server(FakeServerResponse {
            status_line: "403 Forbidden",
            headers: vec![],
            body: r#"{"error":{"message":"missing required scope user:profile SENSITIVE_403"}}"#
                .to_string(),
            delay: Duration::ZERO,
        });
        match fetch_oauth_usage(&url, Duration::from_secs(5), reader.as_ref()) {
            FetchOutcome::Failure { failure, .. } => {
                assert_eq!(failure.connection, ConnectionState::Stale);
                assert_eq!(failure.issue_code, UsageIssueCode::InsufficientScope);
                assert!(!failure.message.contains("SENSITIVE_403"));
                assert!(!failure.message.contains(secret_token));
            }
            other => panic!("expected 403 insufficient scope, got {other:?}"),
        }
        server.join().unwrap();

        // 429 with Retry-After seconds -> RateLimited + RetryAfter duration
        let (url, _, server) = spawn_single_response_server(FakeServerResponse {
            status_line: "429 Too Many Requests",
            headers: vec![("Retry-After", "180")],
            body: r#"{"error":"rate_limited"}"#.to_string(),
            delay: Duration::ZERO,
        });
        match fetch_oauth_usage(&url, Duration::from_secs(5), reader.as_ref()) {
            FetchOutcome::Failure { failure, next_wait } => {
                assert_eq!(failure.issue_code, UsageIssueCode::RateLimited);
                assert!(
                    matches!(next_wait, NextWait::RetryAfter(d) if d == Duration::from_secs(180))
                );
            }
            other => panic!("expected 429 rate limited, got {other:?}"),
        }
        server.join().unwrap();

        // 500 -> QueryFailed + Backoff
        let (url, _, server) = spawn_single_response_server(FakeServerResponse {
            status_line: "500 Internal Server Error",
            headers: vec![],
            body: "INTERNAL_STACK_TRACE".to_string(),
            delay: Duration::ZERO,
        });
        match fetch_oauth_usage(&url, Duration::from_secs(5), reader.as_ref()) {
            FetchOutcome::Failure { failure, next_wait } => {
                assert_eq!(failure.issue_code, UsageIssueCode::QueryFailed);
                assert!(!failure.message.contains("INTERNAL_STACK_TRACE"));
                assert!(matches!(next_wait, NextWait::Backoff));
            }
            other => panic!("expected 500 failure, got {other:?}"),
        }
        server.join().unwrap();

        // 200 Non-JSON -> ParseError + Backoff without leaking body
        let (url, _, server) = spawn_single_response_server(FakeServerResponse {
            status_line: "200 OK",
            headers: vec![],
            body: "<html>PRIVATE_HTML_ERROR</html>".to_string(),
            delay: Duration::ZERO,
        });
        match fetch_oauth_usage(&url, Duration::from_secs(5), reader.as_ref()) {
            FetchOutcome::Failure { failure, next_wait } => {
                assert_eq!(failure.issue_code, UsageIssueCode::ParseError);
                assert!(!failure.message.contains("PRIVATE_HTML_ERROR"));
                assert!(matches!(next_wait, NextWait::Backoff));
            }
            other => panic!("expected ParseError, got {other:?}"),
        }
        server.join().unwrap();

        // Timeout -> Timeout + Backoff
        let (url, _, server) = spawn_single_response_server(FakeServerResponse {
            status_line: "200 OK",
            headers: vec![],
            body: "{}".to_string(),
            delay: Duration::from_millis(600),
        });
        match fetch_oauth_usage(&url, Duration::from_millis(150), reader.as_ref()) {
            FetchOutcome::Failure { failure, next_wait } => {
                assert_eq!(failure.issue_code, UsageIssueCode::Timeout);
                assert!(matches!(next_wait, NextWait::Backoff));
            }
            other => panic!("expected Timeout, got {other:?}"),
        }
        server.join().unwrap();
    }

    #[test]
    fn redirects_are_never_followed_so_authorization_header_cannot_leak() {
        let decoy = TcpListener::bind("127.0.0.1:0").unwrap();
        let decoy_addr = decoy.local_addr().unwrap();
        decoy.set_nonblocking(true).unwrap();

        let location: &'static str =
            Box::leak(format!("http://{decoy_addr}/steal-token").into_boxed_str());
        let (url, _, server) = spawn_single_response_server(FakeServerResponse {
            status_line: "302 Found",
            headers: vec![("Location", location)],
            body: String::new(),
            delay: Duration::ZERO,
        });
        let secret_token = "sk-ant-oat01-REDIRECT-SECRET";
        let (reader, _) = CountingCredentialReader::new(Some(secret_token));

        match fetch_oauth_usage(&url, Duration::from_secs(5), reader.as_ref()) {
            FetchOutcome::Failure { failure, .. } => {
                assert_eq!(failure.issue_code, UsageIssueCode::QueryFailed);
                assert!(!failure.message.contains(secret_token));
            }
            other => panic!("expected redirect rejection, got {other:?}"),
        }
        server.join().unwrap();

        // Decoy server must never have received any redirected request.
        assert!(decoy.accept().is_err());
    }

    #[test]
    fn consent_gate_prevents_any_credential_read_before_consent() {
        let dir = unique_test_dir("consent-gate");
        let endpoint = unique_test_ipc_endpoint("consent-gate");
        let (reader, reads) = CountingCredentialReader::new(Some("sk-ant-oat01-SHOULD-NOT-READ"));
        let adapter = ClaudeAdapter::with_test_config(
            dir.clone(),
            "http://127.0.0.1:1/unreachable".to_string(),
            Duration::from_secs(1),
            reader,
            Some(endpoint),
            Some(dir.to_string_lossy().into_owned()),
        );
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (update_tx, update_rx) = mpsc::channel::<ProviderUpdate>();
        let ctx = ProviderRunContext::new(
            ProviderId::ClaudeCode,
            1,
            None,
            false,
            cmd_rx,
            move |update| update_tx.send(update).is_ok(),
        );
        let worker = thread::spawn(move || adapter.run(ctx));

        let update = update_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(update.kind, ProviderUpdateKind::ConsentRequired));
        assert_eq!(reads.load(Ordering::SeqCst), 0);

        let _ = cmd_tx.send(ProviderCommand::Shutdown);
        worker.join().unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        let _ = fs::remove_dir_all(dir);
    }

    fn unique_test_ipc_endpoint(label: &str) -> String {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        #[cfg(windows)]
        {
            format!(
                r"\\.\pipe\QuotaPacer.ClaudeTest.{label}.{}.{nonce}",
                std::process::id()
            )
        }
        #[cfg(unix)]
        {
            let tag = label.bytes().fold(0u32, |acc, b| {
                acc.wrapping_mul(31).wrapping_add(u32::from(b))
            });
            PathBuf::from("/tmp")
                .join(format!(
                    "qp-c-{}-{tag:06x}-{:08x}",
                    std::process::id(),
                    (nonce & 0xffff_ffff) as u32
                ))
                .join("s.sock")
                .to_string_lossy()
                .into_owned()
        }
    }

    #[cfg(windows)]
    fn send_test_ipc_payload(endpoint: &str, payload: &[u8]) {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, WriteFile, OPEN_EXISTING};

        let wide: Vec<u16> = OsStr::new(endpoint)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        for _ in 0..40 {
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    0,
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                let mut written = 0u32;
                unsafe {
                    let _ = WriteFile(
                        handle,
                        payload.as_ptr(),
                        payload.len() as u32,
                        &mut written,
                        std::ptr::null_mut(),
                    );
                    CloseHandle(handle);
                }
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out connecting to test IPC endpoint {endpoint}");
    }

    #[cfg(unix)]
    fn send_test_ipc_payload(endpoint: &str, payload: &[u8]) {
        use std::os::unix::net::UnixStream;
        for _ in 0..40 {
            if let Ok(mut stream) = UnixStream::connect(endpoint) {
                let _ = stream.write_all(payload);
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out connecting to test IPC endpoint {endpoint}");
    }

    #[test]
    fn merge_state_filters_config_dir_deduplicates_and_applies_newest_wins() {
        let mut state = ClaudeMergeState::new(normalize_config_dir("C:/Users/alice/.claude"));

        // Different account config_dir is ignored.
        let wrong_account = BridgeStatusLineMessage {
            schema_version: 1,
            bridge_version: "0.1.0".to_string(),
            config_dir: "C:/Users/bob/.claude".to_string(),
            observed_at: 1_000,
            five_hour: Some(BridgeRateLimitWindow {
                used_percentage: 50.0,
                resets_at: Some(5_000),
            }),
            seven_day: None,
        };
        assert!(matches!(
            state.apply_live_message(&wrong_account, true, 1_000),
            LiveApplyOutcome::Ignored
        ));
        assert!(!state.is_live_fresh(1_000));

        // Matching account live message is accepted and marks live fresh.
        let live_1 = BridgeStatusLineMessage {
            config_dir: r"C:\Users\alice\.claude\".to_string(),
            ..wrong_account
        };
        let emitted = match state.apply_live_message(&live_1, true, 1_000) {
            LiveApplyOutcome::EmitSnapshot(snapshot) => snapshot,
            other => panic!("expected EmitSnapshot, got {other:?}"),
        };
        assert_eq!(emitted.windows[0].used_percent, Some(50.0));
        assert!(state.is_live_fresh(1_000));
        assert_eq!(
            poll_interval_for_live_freshness(state.is_live_fresh(1_200)),
            FRESH_LIVE_POLL_INTERVAL
        );
        assert_eq!(
            poll_interval_for_live_freshness(state.is_live_fresh(1_400)),
            BASE_POLL_INTERVAL
        );

        // Identical live payload re-sent later is deduplicated (no UI/Pace event).
        let live_dup = BridgeStatusLineMessage {
            observed_at: 1_060,
            ..live_1.clone()
        };
        assert!(matches!(
            state.apply_live_message(&live_dup, true, 1_060),
            LiveApplyOutcome::Deduplicated
        ));

        // Late OAuth snapshot (observed_at = 950 < live 1060) does NOT overwrite fresher live 50%.
        let late_oauth = parse_oauth_usage_response(
            r#"{"five_hour":{"utilization":30.0,"resets_at":"2026-11-29T04:20:00Z"}}"#,
            950,
        )
        .unwrap();
        let merged_late = state.apply_oauth_snapshot(late_oauth, 1_100);
        assert_eq!(merged_late.windows[0].used_percent, Some(50.0));

        // Newer OAuth snapshot (observed_at = 1200 > live 1060) DOES win.
        let newer_oauth = parse_oauth_usage_response(
            r#"{"five_hour":{"utilization":60.0,"resets_at":"2026-11-29T04:20:00Z"}}"#,
            1_200,
        )
        .unwrap();
        let merged_newer = state.apply_oauth_snapshot(newer_oauth, 1_200);
        assert_eq!(merged_newer.windows[0].used_percent, Some(60.0));
        assert_eq!(merged_newer.windows[0].freshness, Freshness::Confirmed);
    }

    #[test]
    fn statusline_only_mode_emits_session_reported_without_reading_tokens() {
        let dir = unique_test_dir("statusline-only");
        let endpoint = unique_test_ipc_endpoint("statusline-only");
        let (reader, reads) = CountingCredentialReader::new(Some("sk-ant-oat01-NEVER-READ"));
        let mut adapter = ClaudeAdapter::with_test_config(
            dir.clone(),
            "http://127.0.0.1:1/unreachable".to_string(),
            Duration::from_secs(1),
            reader,
            Some(endpoint.clone()),
            Some(dir.to_string_lossy().into_owned()),
        );
        let path = dir.join("settings.json");
        let source = dir.join("test-bridge");
        fs::write(&source, b"test-bridge").unwrap();
        let manager = StatusLineManager::for_test(
            dir.join("app"),
            dir.join("stable").join(if cfg!(windows) {
                "quotapacer-bridge.exe"
            } else {
                "quotapacer-bridge"
            }),
            source,
            crate::statusline::managed::ManagedSettingsLocations {
                file_path: dir.join("managed.json"),
                drop_in_dir: dir.join("managed.d"),
            },
            vec![path.clone()],
        );
        adapter.statusline = Some(manager.clone());
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (update_tx, update_rx) = mpsc::channel::<ProviderUpdate>();
        let ctx = ProviderRunContext::new(
            ProviderId::ClaudeCode,
            1,
            None,
            false,
            cmd_rx,
            move |update| update_tx.send(update).is_ok(),
        );
        let worker = thread::spawn(move || adapter.run(ctx));

        let first = update_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(first.kind, ProviderUpdateKind::ConsentRequired));

        assert_eq!(
            manager.connect_profile(&path).unwrap().status,
            crate::statusline::StatusLineStatus::Connected
        );
        cmd_tx.send(ProviderCommand::Refresh).unwrap();
        let linked = update_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(linked.kind, ProviderUpdateKind::WaitingForSession));
        manager.disconnect_profile(&path).unwrap();
        cmd_tx.send(ProviderCommand::Refresh).unwrap();
        let unlinked = update_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(unlinked.kind, ProviderUpdateKind::ConsentRequired));
        assert_eq!(
            manager.connect_profile(&path).unwrap().status,
            crate::statusline::StatusLineStatus::Connected
        );
        cmd_tx.send(ProviderCommand::Refresh).unwrap();
        assert!(matches!(
            update_rx.recv_timeout(Duration::from_secs(2)).unwrap().kind,
            ProviderUpdateKind::WaitingForSession
        ));

        let live_msg = BridgeStatusLineMessage {
            schema_version: 1,
            bridge_version: "0.1.0".to_string(),
            config_dir: dir.to_string_lossy().into_owned(),
            observed_at: unix_timestamp(),
            five_hour: Some(BridgeRateLimitWindow {
                used_percentage: 44.0,
                resets_at: Some(unix_timestamp() + 3_600),
            }),
            seven_day: None,
        };
        send_test_ipc_payload(&endpoint, &serde_json::to_vec(&live_msg).unwrap());

        let second = update_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        match second.kind {
            ProviderUpdateKind::Snapshot {
                windows,
                warning_code,
                ..
            } => {
                assert_eq!(windows.len(), 1);
                assert_eq!(windows[0].used_percent, Some(44.0));
                assert_eq!(windows[0].freshness, Freshness::SessionReported);
                assert_eq!(warning_code, Some(UsageIssueCode::OAuthConsentRequired));
            }
            other => panic!("expected Snapshot, got {other:?}"),
        }
        assert_eq!(reads.load(Ordering::SeqCst), 0);

        let _ = cmd_tx.send(ProviderCommand::Shutdown);
        worker.join().unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn credentials_parser_reads_only_access_token_and_never_refresh_token() {
        let json = r#"{
            "claudeAiOauth": {
                "accessToken": "  sk-ant-oat01-ACCESS  ",
                "refreshToken": "sk-ant-ort01-REFRESH-MUST-BE-IGNORED"
            }
        }"#;
        let token = parse_access_token_from_credentials_json(json).unwrap();
        assert_eq!(token, "sk-ant-oat01-ACCESS");

        let only_refresh = r#"{
            "claudeAiOauth": {
                "refreshToken": "sk-ant-ort01-REFRESH-ONLY"
            }
        }"#;
        assert_eq!(parse_access_token_from_credentials_json(only_refresh), None);
        assert_eq!(
            parse_access_token_from_credentials_json("sk-ant-raw-non-json-string"),
            None
        );
    }

    #[test]
    fn auth_status_probe_classifies_login_required_and_api_key_without_retaining_pii() {
        let dir = unique_test_dir("auth-status");
        let logged_out_cli = write_fake_claude_cli(
            &dir,
            "2.1.332 (Claude Code)",
            r#"{"loggedIn":false,"email":"user@example.com","orgName":"Secret Org"}"#,
        );
        let (_tx, rx) = mpsc::channel();
        let outcome = probe_auth_status(&logged_out_cli, &dir, Duration::from_secs(3), &rx);
        match outcome {
            AuthProbeOutcome::LoginRequired(failure) => {
                assert_eq!(failure.connection, ConnectionState::LoginRequired);
                assert!(!failure.message.contains("user@example.com"));
                assert!(!failure.message.contains("Secret Org"));
            }
            other => panic!("expected LoginRequired, got {other:?}"),
        }

        let api_key_dir = unique_test_dir("auth-status-apikey");
        let api_key_cli = write_fake_claude_cli(
            &api_key_dir,
            "2.1.332 (Claude Code)",
            r#"{"loggedIn":true,"authMethod":"api_key","email":"secret@example.com"}"#,
        );
        let outcome = probe_auth_status(&api_key_cli, &api_key_dir, Duration::from_secs(3), &rx);
        match outcome {
            AuthProbeOutcome::UnsupportedAuth(failure) => {
                assert_eq!(failure.connection, ConnectionState::UnsupportedAuth);
                assert_eq!(failure.issue_code, UsageIssueCode::ApiKeyAuthUnsupported);
                assert!(!failure.message.contains("secret@example.com"));
            }
            other => panic!("expected UnsupportedAuth, got {other:?}"),
        }

        let oauth_dir = unique_test_dir("auth-status-oauth");
        let oauth_cli = write_fake_claude_cli(
            &oauth_dir,
            "2.1.332 (Claude Code)",
            r#"{"loggedIn":true,"authMethod":"claudeai","email":"oauth@example.com"}"#,
        );
        let info = ClaudeAdapter::new(oauth_dir.clone(), None)
            .inspect_cli(Some(oauth_cli.clone()))
            .unwrap();
        assert_eq!(info.version, "2.1.332 (Claude Code)");
        assert_eq!(
            probe_auth_status(&oauth_cli, &oauth_dir, Duration::from_secs(3), &rx),
            AuthProbeOutcome::Proceed
        );

        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(api_key_dir);
        let _ = fs::remove_dir_all(oauth_dir);
    }

    #[test]
    fn retry_after_parser_supports_seconds_http_date_and_24h_cap() {
        let now = 1_764_385_200;
        assert_eq!(parse_retry_after("45", now), Some(Duration::from_secs(45)));
        assert_eq!(parse_retry_after("0", now), Some(Duration::from_secs(1)));
        assert_eq!(
            parse_retry_after("999999", now),
            Some(Duration::from_secs(MAX_RETRY_AFTER_SECS))
        );
        let future_date = chrono::DateTime::from_timestamp(now + 120, 0)
            .unwrap()
            .to_rfc2822();
        assert_eq!(
            parse_retry_after(&future_date, now),
            Some(Duration::from_secs(120))
        );
        assert_eq!(parse_retry_after("not-a-date", now), None);
        assert_eq!(poll_interval_for_live_freshness(false), BASE_POLL_INTERVAL);
        assert_eq!(
            poll_interval_for_live_freshness(true),
            FRESH_LIVE_POLL_INTERVAL
        );
    }

    #[test]
    #[ignore = "개발 환경에서 사용자가 동의한 경우 수동 실행: 로컬 토큰으로 실제 사용량 1회 조회"]
    fn fetches_real_claude_oauth_usage_once_when_manually_invoked() {
        let reader = SystemCredentialReader;
        match fetch_oauth_usage(DEFAULT_OAUTH_USAGE_URL, REQUEST_TIMEOUT, &reader) {
            FetchOutcome::Snapshot(snapshot) => {
                assert!(
                    !snapshot.windows.is_empty()
                        || snapshot.extra_usage == Some(ExtraUsageStatus::SpendManaged),
                    "expected at least one usage window or spend-managed status"
                );
                let has_primary = snapshot
                    .windows
                    .iter()
                    .any(|w| w.id == "claude_code/five_hour" || w.id == "claude_code/seven_day");
                assert!(
                    has_primary || snapshot.extra_usage == Some(ExtraUsageStatus::SpendManaged)
                );
            }
            FetchOutcome::Failure { failure, .. } => {
                panic!(
                    "real Claude OAuth usage check failed: {:?}",
                    failure.issue_code
                );
            }
        }
    }
}
