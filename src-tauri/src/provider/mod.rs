pub mod antigravity;
pub mod claude;
pub mod cli_locator;
pub mod codex;

use crate::usage::{ConnectionState, ExtraUsageStatus, ProviderId, UsageIssueCode, UsageWindow};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

const DEFAULT_RETRY_DELAYS: [Duration; 6] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(60),
];

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliInfo {
    pub path: String,
    pub version: String,
    pub meets_recommended_version: bool,
    pub app_server_supported: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderFailure {
    pub connection: ConnectionState,
    pub issue_code: UsageIssueCode,
    pub message: String,
}

#[derive(Debug)]
pub enum ProviderCommand {
    Refresh,
    Shutdown,
}

#[derive(Clone, Debug)]
pub enum ProviderUpdateKind {
    Connecting,
    ConsentRequired,
    WaitingForSession,
    Snapshot {
        windows: Vec<UsageWindow>,
        fallback_active: bool,
        extra_usage: Option<ExtraUsageStatus>,
        featured_window_id: Option<String>,
        observed_at: i64,
        warning_code: Option<UsageIssueCode>,
        warning: Option<String>,
    },
    Failure(ProviderFailure),
}

#[derive(Clone, Debug)]
pub struct ProviderUpdate {
    pub provider: ProviderId,
    pub config_generation: u64,
    pub revision: u64,
    pub kind: ProviderUpdateKind,
}

pub struct ProviderRunContext {
    pub provider: ProviderId,
    pub config_generation: u64,
    pub executable_path: Option<PathBuf>,
    pub oauth_consent: bool,
    pub commands: Receiver<ProviderCommand>,
    emit_update: Box<dyn Fn(ProviderUpdate) -> bool + Send>,
    next_revision: u64,
}

impl ProviderRunContext {
    pub fn new<F>(
        provider: ProviderId,
        config_generation: u64,
        executable_path: Option<PathBuf>,
        oauth_consent: bool,
        commands: Receiver<ProviderCommand>,
        emit_update: F,
    ) -> Self
    where
        F: Fn(ProviderUpdate) -> bool + Send + 'static,
    {
        Self {
            provider,
            config_generation,
            executable_path,
            oauth_consent,
            commands,
            emit_update: Box::new(emit_update),
            next_revision: 0,
        }
    }

    pub fn emit(&mut self, kind: ProviderUpdateKind) -> bool {
        self.next_revision = self.next_revision.saturating_add(1);
        (self.emit_update)(ProviderUpdate {
            provider: self.provider,
            config_generation: self.config_generation,
            revision: self.next_revision,
            kind,
        })
    }
}

pub trait ProviderAdapter: Send + Sync + 'static {
    fn id(&self) -> ProviderId;
    fn resolve_executable(&self, explicit: Option<&Path>) -> Result<PathBuf, ProviderFailure>;
    fn inspect_cli(&self, explicit: Option<PathBuf>) -> Result<CliInfo, String>;
    fn run(&self, ctx: ProviderRunContext);
}

#[derive(Debug, Default)]
pub struct RetryBackoff {
    index: usize,
}

impl RetryBackoff {
    pub fn next_delay(&mut self) -> Duration {
        let delay = DEFAULT_RETRY_DELAYS[self.index.min(DEFAULT_RETRY_DELAYS.len() - 1)];
        self.index = (self.index + 1).min(DEFAULT_RETRY_DELAYS.len() - 1);
        delay
    }

    pub fn reset(&mut self) {
        self.index = 0;
    }
}
