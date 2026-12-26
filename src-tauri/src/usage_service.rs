use crate::pace::PaceService;
use crate::provider::antigravity::AntigravityAdapter;
use crate::provider::claude::ClaudeAdapter;
use crate::provider::codex::CodexAdapter;
use crate::provider::{
    CliInfo, ProviderAdapter, ProviderCommand, ProviderRunContext, ProviderUpdate,
    ProviderUpdateKind,
};
use crate::settings::SettingsStore;
use crate::statusline::StatusLineManager;
use crate::usage::{
    collect_provider_scope_info, filter_provider_state, project_overlay_layout, ConnectionState,
    ProviderId, ProviderScopeInfo, ProviderUsageState, UsageIssueCode, UsageViewState,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use tauri::{AppHandle, Emitter};

struct ProviderSlot {
    config_generation: u64,
    last_revision: u64,
    state: ProviderUsageState,
}

pub struct UsageAggregator {
    revision: u64,
    order: Vec<ProviderId>,
    slots: HashMap<ProviderId, ProviderSlot>,
    display_providers: Vec<ProviderId>,
    hidden_scopes: HashMap<ProviderId, Vec<String>>,
}

impl UsageAggregator {
    pub fn new(providers: Vec<(ProviderId, bool)>, display_providers: Vec<ProviderId>) -> Self {
        let mut order = Vec::with_capacity(providers.len());
        let mut slots = HashMap::with_capacity(providers.len());
        for (provider, enabled) in providers {
            order.push(provider);
            let state = if enabled {
                ProviderUsageState::starting(provider)
            } else {
                ProviderUsageState::disabled(provider)
            };
            slots.insert(
                provider,
                ProviderSlot {
                    config_generation: 0,
                    last_revision: 0,
                    state,
                },
            );
        }
        Self {
            revision: 0,
            order,
            slots,
            display_providers,
            hidden_scopes: HashMap::new(),
        }
    }

    pub fn set_display_providers(&mut self, display_providers: Vec<ProviderId>) -> UsageViewState {
        self.display_providers = display_providers;
        self.revision = self.revision.saturating_add(1);
        self.snapshot()
    }

    pub fn set_hidden_scopes(
        &mut self,
        hidden_scopes: HashMap<ProviderId, Vec<String>>,
    ) -> UsageViewState {
        self.hidden_scopes = hidden_scopes;
        self.revision = self.revision.saturating_add(1);
        self.snapshot()
    }

    pub fn scope_catalog(&self) -> HashMap<ProviderId, ProviderScopeInfo> {
        self.order
            .iter()
            .filter_map(|id| {
                self.slots
                    .get(id)
                    .map(|slot| (*id, collect_provider_scope_info(&slot.state.windows)))
            })
            .collect()
    }

    pub fn activate_generation(&mut self, provider: ProviderId, enabled: bool) -> u64 {
        let slot = self.slots.entry(provider).or_insert_with(|| {
            self.order.push(provider);
            ProviderSlot {
                config_generation: 0,
                last_revision: 0,
                state: ProviderUsageState::disabled(provider),
            }
        });
        slot.config_generation = slot.config_generation.saturating_add(1);
        slot.last_revision = 0;
        if enabled {
            if slot.state.enabled {
                slot.state.connection = ConnectionState::Starting;
                slot.state.issue_code = None;
                slot.state.error_message = None;
            } else {
                slot.state = ProviderUsageState::starting(provider);
            }
        } else {
            slot.state = ProviderUsageState::disabled(provider);
        }
        self.revision = self.revision.saturating_add(1);
        slot.config_generation
    }

    pub fn activate_consent_required(&mut self, provider: ProviderId) -> u64 {
        let slot = self.slots.entry(provider).or_insert_with(|| {
            self.order.push(provider);
            ProviderSlot {
                config_generation: 0,
                last_revision: 0,
                state: ProviderUsageState::consent_required(provider),
            }
        });
        slot.config_generation = slot.config_generation.saturating_add(1);
        slot.last_revision = 0;
        slot.state = ProviderUsageState::consent_required(provider);
        self.revision = self.revision.saturating_add(1);
        slot.config_generation
    }

    pub fn apply_update(&mut self, update: ProviderUpdate) -> Option<UsageViewState> {
        let slot = self.slots.get_mut(&update.provider)?;
        if update.config_generation != slot.config_generation {
            return None;
        }
        if update.revision <= slot.last_revision {
            return None;
        }
        slot.last_revision = update.revision;
        match update.kind {
            ProviderUpdateKind::Connecting => {
                slot.state.connection = ConnectionState::Starting;
                slot.state.issue_code = None;
                slot.state.error_message = None;
            }
            ProviderUpdateKind::WaitingForSession => {
                slot.state = ProviderUsageState::consent_required(update.provider);
                slot.state.issue_code = Some(UsageIssueCode::WaitingForSession);
            }
            ProviderUpdateKind::ConsentRequired => {
                slot.state = ProviderUsageState::consent_required(update.provider);
            }
            ProviderUpdateKind::Snapshot {
                windows,
                fallback_active,
                extra_usage,
                featured_window_id,
                observed_at,
                warning_code,
                warning,
            } => {
                slot.state = ProviderUsageState::successful(
                    update.provider,
                    windows,
                    fallback_active,
                    extra_usage,
                    featured_window_id,
                    observed_at,
                    warning_code,
                    warning,
                );
            }
            ProviderUpdateKind::Failure(failure) => {
                slot.state = ProviderUsageState::failure_from(
                    &slot.state,
                    failure.connection,
                    failure.issue_code,
                    failure.message,
                );
            }
        }
        self.revision = self.revision.saturating_add(1);
        Some(self.snapshot())
    }

    pub fn snapshot(&self) -> UsageViewState {
        let providers: Vec<ProviderUsageState> = self
            .order
            .iter()
            .filter_map(|id| {
                let slot = self.slots.get(id)?;
                let hidden = self.hidden_scopes.get(id).map(Vec::as_slice).unwrap_or(&[]);
                Some(filter_provider_state(&slot.state, hidden))
            })
            .collect();
        let layout = project_overlay_layout(&providers, &self.display_providers);
        UsageViewState {
            revision: self.revision,
            providers,
            layout,
        }
    }
}

#[derive(Clone)]
pub struct UsageService {
    state: Arc<Mutex<UsageViewState>>,
    scope_catalog: Arc<Mutex<HashMap<ProviderId, ProviderScopeInfo>>>,
    events: Sender<AggregatorEvent>,
    adapters: Arc<HashMap<ProviderId, Arc<dyn ProviderAdapter>>>,
}

enum ServiceCommand {
    StatusLineChanged,
    Refresh,
    ConfigChanged(ProviderId),
    DisplayProvidersChanged(Vec<ProviderId>),
    HiddenScopesChanged(HashMap<ProviderId, Vec<String>>),
    Shutdown,
}

enum AggregatorEvent {
    Command(ServiceCommand),
    Update(ProviderUpdate),
}

impl UsageService {
    pub fn start(
        app: AppHandle,
        settings: SettingsStore,
        pace: PaceService,
        statusline: StatusLineManager,
        working_dir: PathBuf,
    ) -> Self {
        let mut adapter_map: HashMap<ProviderId, Arc<dyn ProviderAdapter>> = HashMap::new();
        let codex: Arc<dyn ProviderAdapter> = Arc::new(CodexAdapter);
        adapter_map.insert(codex.id(), codex);
        let claude: Arc<dyn ProviderAdapter> =
            Arc::new(ClaudeAdapter::new(working_dir.clone(), Some(statusline)));
        adapter_map.insert(claude.id(), claude);
        let antigravity: Arc<dyn ProviderAdapter> = Arc::new(AntigravityAdapter::new(working_dir));
        adapter_map.insert(antigravity.id(), antigravity);
        let adapters = Arc::new(adapter_map);

        let (events, receiver) = mpsc::channel();
        let core = AggregatorCore::new(settings, adapters.clone(), events.clone());
        let state = Arc::new(Mutex::new(core.snapshot()));
        let scope_catalog = Arc::new(Mutex::new(core.scope_catalog()));

        let runtime = AggregatorRuntime {
            app,
            pace,
            core,
            shared_state: state.clone(),
            shared_scope_catalog: scope_catalog.clone(),
        };

        thread::Builder::new()
            .name("usage-aggregator".to_string())
            .spawn(move || runtime.run(receiver))
            .expect("failed to start usage aggregator");

        Self {
            state,
            scope_catalog,
            events,
            adapters,
        }
    }

    pub fn inspect_cli(
        &self,
        provider: ProviderId,
        explicit: Option<PathBuf>,
    ) -> Result<CliInfo, String> {
        let adapter = self
            .adapters
            .get(&provider)
            .ok_or_else(|| format!("아직 지원하지 않는 provider입니다: {}", provider.as_str()))?;
        adapter.inspect_cli(explicit)
    }

    pub fn state(&self) -> UsageViewState {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_else(|_| {
                let providers = vec![ProviderUsageState::failure_from(
                    &ProviderUsageState::starting(ProviderId::Codex),
                    ConnectionState::Error,
                    UsageIssueCode::QueryFailed,
                    "사용량 상태를 읽을 수 없습니다.",
                )];
                let layout = project_overlay_layout(&providers, &ProviderId::REGISTERED);
                UsageViewState {
                    revision: 0,
                    providers,
                    layout,
                }
            })
    }

    pub fn statusline_changed(&self) {
        let _ = self
            .events
            .send(AggregatorEvent::Command(ServiceCommand::StatusLineChanged));
    }

    pub fn refresh(&self) {
        let _ = self
            .events
            .send(AggregatorEvent::Command(ServiceCommand::Refresh));
    }

    pub fn config_changed(&self, provider: ProviderId) {
        let _ = self
            .events
            .send(AggregatorEvent::Command(ServiceCommand::ConfigChanged(
                provider,
            )));
    }

    pub fn provider_scope_info(&self, provider: ProviderId) -> ProviderScopeInfo {
        self.scope_catalog
            .lock()
            .ok()
            .and_then(|catalog| catalog.get(&provider).cloned())
            .unwrap_or_default()
    }

    pub fn set_display_providers(&self, display_providers: Vec<ProviderId>) {
        let _ = self.events.send(AggregatorEvent::Command(
            ServiceCommand::DisplayProvidersChanged(display_providers),
        ));
    }

    pub fn set_hidden_scopes(&self, hidden_scopes: HashMap<ProviderId, Vec<String>>) {
        let _ = self.events.send(AggregatorEvent::Command(
            ServiceCommand::HiddenScopesChanged(hidden_scopes),
        ));
    }

    pub fn shutdown(&self) {
        let _ = self
            .events
            .send(AggregatorEvent::Command(ServiceCommand::Shutdown));
    }
}

struct AggregatorCore {
    settings: SettingsStore,
    adapters: Arc<HashMap<ProviderId, Arc<dyn ProviderAdapter>>>,
    aggregator: UsageAggregator,
    workers: HashMap<ProviderId, Sender<ProviderCommand>>,
    event_tx: Sender<AggregatorEvent>,
}

impl AggregatorCore {
    fn new(
        settings: SettingsStore,
        adapters: Arc<HashMap<ProviderId, Arc<dyn ProviderAdapter>>>,
        event_tx: Sender<AggregatorEvent>,
    ) -> Self {
        let initial_providers = ProviderId::REGISTERED
            .iter()
            .map(|&provider| {
                let entry = settings.provider(provider);
                // 첫 실행 스캔이 대기 중인 등록 provider는 백그라운드 스캔 중 Starting 상태를 유지한다.
                let initially_starting = entry.enabled
                    || (!entry.initial_scan_completed && adapters.contains_key(&provider));
                (provider, initially_starting)
            })
            .collect::<Vec<_>>();
        let mut aggregator = UsageAggregator::new(initial_providers, settings.display_providers());
        aggregator.hidden_scopes = settings.hidden_scopes_map();
        let claude_entry = settings.provider(ProviderId::ClaudeCode);
        if claude_entry.enabled && !claude_entry.oauth_consent {
            aggregator.activate_consent_required(ProviderId::ClaudeCode);
        }
        Self {
            settings,
            adapters,
            aggregator,
            workers: HashMap::new(),
            event_tx,
        }
    }

    fn snapshot(&self) -> UsageViewState {
        self.aggregator.snapshot()
    }

    fn scope_catalog(&self) -> HashMap<ProviderId, ProviderScopeInfo> {
        self.aggregator.scope_catalog()
    }

    fn run_initial_scans(&mut self) -> Vec<UsageViewState> {
        let mut updates = Vec::new();
        for provider in ProviderId::REGISTERED {
            let Some(adapter) = self.adapters.get(&provider).cloned() else {
                continue;
            };
            let scan_pending = !self.settings.provider(provider).initial_scan_completed;
            let _ = self
                .settings
                .ensure_initial_scan(provider, || adapter.inspect_cli(None).is_ok());
            if scan_pending || self.settings.provider(provider).enabled {
                updates.push(self.reconcile_provider(provider));
            }
        }
        updates
    }

    fn reconcile_provider(&mut self, provider: ProviderId) -> UsageViewState {
        if let Some(previous_worker) = self.workers.remove(&provider) {
            let _ = previous_worker.send(ProviderCommand::Shutdown);
        }

        let entry = self.settings.provider(provider);
        let enabled = entry.enabled;
        // Enabling a provider may add it to the saved display set.
        self.aggregator.display_providers = self.settings.display_providers();
        self.aggregator.hidden_scopes = self.settings.hidden_scopes_map();
        let generation = if provider == ProviderId::ClaudeCode && enabled && !entry.oauth_consent {
            // Keep ConsentRequired state while spawning Claude's IPC-only statusLine listener
            // (ClaudeAdapter never touches credentials when `oauth_consent == false`).
            self.aggregator.activate_consent_required(provider)
        } else {
            self.aggregator.activate_generation(provider, enabled)
        };
        let snapshot = self.aggregator.snapshot();

        if !enabled {
            return snapshot;
        }
        let Some(adapter) = self.adapters.get(&provider).cloned() else {
            return snapshot;
        };

        let executable_path = self.settings.provider_executable(provider);
        let (command_tx, command_rx) = mpsc::channel();
        let event_tx = self.event_tx.clone();
        let ctx = ProviderRunContext::new(
            provider,
            generation,
            executable_path,
            entry.oauth_consent,
            command_rx,
            move |update| event_tx.send(AggregatorEvent::Update(update)).is_ok(),
        );

        let thread_name = format!("provider-{}-worker", provider.as_str());
        if thread::Builder::new()
            .name(thread_name)
            .spawn(move || adapter.run(ctx))
            .is_ok()
        {
            self.workers.insert(provider, command_tx);
        }
        snapshot
    }

    fn handle_refresh(&mut self) {
        for worker in self.workers.values() {
            let _ = worker.send(ProviderCommand::Refresh);
        }
    }

    fn handle_display_providers_changed(
        &mut self,
        display_providers: Vec<ProviderId>,
    ) -> UsageViewState {
        self.aggregator.set_display_providers(display_providers)
    }

    fn handle_hidden_scopes_changed(
        &mut self,
        hidden_scopes: HashMap<ProviderId, Vec<String>>,
    ) -> UsageViewState {
        self.aggregator.set_hidden_scopes(hidden_scopes)
    }

    fn handle_shutdown(&mut self) {
        for worker in self.workers.values() {
            let _ = worker.send(ProviderCommand::Shutdown);
        }
        self.workers.clear();
    }

    fn apply_update(&mut self, update: ProviderUpdate) -> Option<UsageViewState> {
        self.aggregator.apply_update(update)
    }
}

struct AggregatorRuntime {
    app: AppHandle,
    pace: PaceService,
    core: AggregatorCore,
    shared_state: Arc<Mutex<UsageViewState>>,
    shared_scope_catalog: Arc<Mutex<HashMap<ProviderId, ProviderScopeInfo>>>,
}

impl AggregatorRuntime {
    fn run(mut self, receiver: Receiver<AggregatorEvent>) {
        let initial_updates = self.core.run_initial_scans();
        for state in initial_updates {
            self.publish(state);
        }

        while let Ok(event) = receiver.recv() {
            match event {
                AggregatorEvent::Command(ServiceCommand::StatusLineChanged) => {
                    let id = ProviderId::ClaudeCode;
                    if self.core.aggregator.slots.get(&id).is_some_and(|slot| {
                        slot.state.connection == ConnectionState::ConsentRequired
                    }) {
                        if let Some(worker) = self.core.workers.get(&id) {
                            let _ = worker.send(ProviderCommand::Refresh);
                        }
                    }
                }
                AggregatorEvent::Command(ServiceCommand::Refresh) => {
                    self.core.handle_refresh();
                }
                AggregatorEvent::Command(ServiceCommand::ConfigChanged(provider)) => {
                    let next_state = self.core.reconcile_provider(provider);
                    self.pace.recompute(&next_state);
                    self.publish(next_state);
                }
                AggregatorEvent::Command(ServiceCommand::DisplayProvidersChanged(providers)) => {
                    let next_state = self.core.handle_display_providers_changed(providers);
                    self.publish(next_state);
                }
                AggregatorEvent::Command(ServiceCommand::HiddenScopesChanged(hidden_scopes)) => {
                    let next_state = self.core.handle_hidden_scopes_changed(hidden_scopes);
                    self.pace.recompute(&next_state);
                    self.publish(next_state);
                }
                AggregatorEvent::Command(ServiceCommand::Shutdown) => {
                    self.core.handle_shutdown();
                    break;
                }
                AggregatorEvent::Update(update) => {
                    let provider_id = update.provider;
                    let is_snapshot = matches!(update.kind, ProviderUpdateKind::Snapshot { .. });
                    if let Some(next_state) = self.core.apply_update(update) {
                        if is_snapshot {
                            self.pace.process_provider(&next_state, provider_id);
                        }
                        self.publish(next_state);
                    }
                }
            }
        }
    }

    fn publish(&self, next_state: UsageViewState) {
        if let Ok(mut shared) = self.shared_state.lock() {
            *shared = next_state.clone();
        }
        if let Ok(mut catalog) = self.shared_scope_catalog.lock() {
            *catalog = self.core.scope_catalog();
        }
        crate::sync_provider_menus(&self.app, &next_state);
        crate::notify_native_usage_changed(&self.app, &next_state);
        let _ = self.app.emit("usage://view-changed", next_state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{CliInfo, ProviderFailure};
    use crate::usage::{namespaced_window_id, Freshness, ScopeKind, UsageWindow, UsageWindowRole};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct FakeProviderAdapter {
        provider: ProviderId,
        inspect_ok: bool,
        inspect_count: Arc<AtomicUsize>,
        run_count: Arc<AtomicUsize>,
        refresh_count: Arc<AtomicUsize>,
        last_executable: Arc<Mutex<Option<PathBuf>>>,
        refresh_notified: Mutex<Sender<()>>,
    }

    struct FakeAdapterHandles {
        adapter: Arc<FakeProviderAdapter>,
        inspect_count: Arc<AtomicUsize>,
        run_count: Arc<AtomicUsize>,
        refresh_count: Arc<AtomicUsize>,
        last_executable: Arc<Mutex<Option<PathBuf>>>,
        refresh_rx: Receiver<()>,
    }

    impl FakeAdapterHandles {
        fn new(provider: ProviderId, inspect_ok: bool) -> Self {
            let inspect_count = Arc::new(AtomicUsize::new(0));
            let run_count = Arc::new(AtomicUsize::new(0));
            let refresh_count = Arc::new(AtomicUsize::new(0));
            let last_executable = Arc::new(Mutex::new(None));
            let (refresh_tx, refresh_rx) = mpsc::channel();
            let adapter = Arc::new(FakeProviderAdapter {
                provider,
                inspect_ok,
                inspect_count: inspect_count.clone(),
                run_count: run_count.clone(),
                refresh_count: refresh_count.clone(),
                last_executable: last_executable.clone(),
                refresh_notified: Mutex::new(refresh_tx),
            });
            Self {
                adapter,
                inspect_count,
                run_count,
                refresh_count,
                last_executable,
                refresh_rx,
            }
        }
    }

    impl ProviderAdapter for FakeProviderAdapter {
        fn id(&self) -> ProviderId {
            self.provider
        }

        fn resolve_executable(&self, _explicit: Option<&Path>) -> Result<PathBuf, ProviderFailure> {
            Err(ProviderFailure {
                connection: ConnectionState::CliMissing,
                issue_code: UsageIssueCode::CliNotFound,
                message: "fake".to_string(),
            })
        }

        fn inspect_cli(&self, _explicit: Option<PathBuf>) -> Result<CliInfo, String> {
            self.inspect_count.fetch_add(1, Ordering::SeqCst);
            if self.inspect_ok {
                Ok(CliInfo {
                    path: format!("fake-{}", self.provider.as_str()),
                    version: "1.5.19".to_string(),
                    meets_recommended_version: true,
                    app_server_supported: self.provider == ProviderId::Codex,
                })
            } else {
                Err("missing".to_string())
            }
        }

        fn run(&self, mut ctx: ProviderRunContext) {
            self.run_count.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut last) = self.last_executable.lock() {
                *last = ctx.executable_path.clone();
            }
            if self.provider == ProviderId::ClaudeCode && !ctx.oauth_consent {
                let _ = ctx.emit(ProviderUpdateKind::ConsentRequired);
            } else {
                let _ = ctx.emit(ProviderUpdateKind::Connecting);
            }
            while let Ok(command) = ctx.commands.recv() {
                match command {
                    ProviderCommand::Refresh => {
                        self.refresh_count.fetch_add(1, Ordering::SeqCst);
                        if let Ok(sender) = self.refresh_notified.lock() {
                            let _ = sender.send(());
                        }
                    }
                    ProviderCommand::Shutdown => break,
                }
            }
        }
    }

    fn unique_settings_path(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "quota-pacer-usage-service-{label}-{}-{}.json",
            std::process::id(),
            nonce
        ))
    }

    fn sample_window(id: &str, used_percent: f64) -> UsageWindow {
        UsageWindow {
            id: namespaced_window_id(ProviderId::Codex, id),
            provider: ProviderId::Codex,
            scope: ScopeKind::Account,
            scope_label: None,
            role: UsageWindowRole::Regular,
            used_percent: Some(used_percent),
            remaining_percent: Some(100.0 - used_percent),
            window_duration_mins: Some(300),
            resets_at: Some(2_000_000),
            freshness: Freshness::Confirmed,
            observed_at: Some(1_000_000),
        }
    }

    fn snapshot_update(
        provider: ProviderId,
        config_generation: u64,
        revision: u64,
        used_percent: f64,
    ) -> ProviderUpdate {
        let window = sample_window("codex:primary", used_percent);
        let featured = Some(window.id.clone());
        ProviderUpdate {
            provider,
            config_generation,
            revision,
            kind: ProviderUpdateKind::Snapshot {
                windows: vec![window],
                fallback_active: false,
                extra_usage: None,
                featured_window_id: featured,
                observed_at: 1_000_000,
                warning_code: None,
                warning: None,
            },
        }
    }

    #[test]
    fn linked_session_waits_with_settings_access_until_usage_arrives() {
        let provider = ProviderId::ClaudeCode;
        let mut aggregator = UsageAggregator::new(vec![(provider, true)], vec![provider]);
        let generation = aggregator.activate_consent_required(provider);
        let view = aggregator
            .apply_update(ProviderUpdate {
                provider,
                config_generation: generation,
                revision: 1,
                kind: ProviderUpdateKind::WaitingForSession,
            })
            .unwrap();
        let state = view.provider(provider).unwrap();
        assert_eq!(state.connection, ConnectionState::ConsentRequired);
        assert_eq!(state.issue_code, Some(UsageIssueCode::WaitingForSession));
        let model = crate::overlay_model::build_middle_overlay(
            &view,
            &Default::default(),
            &HashMap::new(),
            crate::overlay_model::ClockContext::fixed(0, 0),
            crate::settings::Language::Ko,
        );
        let lane = model.single.unwrap();
        assert_eq!(lane.status_title.as_deref(), Some("첫 세션 수신 대기"));
        assert!(lane.action.is_some());
    }

    #[test]
    fn aggregator_drops_updates_from_stale_config_generation() {
        let mut aggregator = UsageAggregator::new(
            vec![(ProviderId::Codex, true)],
            ProviderId::REGISTERED.to_vec(),
        );
        let gen1 = aggregator.activate_generation(ProviderId::Codex, true);
        let first = aggregator
            .apply_update(snapshot_update(ProviderId::Codex, gen1, 1, 25.0))
            .unwrap();
        assert_eq!(
            first.provider(ProviderId::Codex).unwrap().windows[0].used_percent,
            Some(25.0)
        );

        // Simulate path replacement moving Codex to a new config generation.
        let gen2 = aggregator.activate_generation(ProviderId::Codex, true);
        assert!(gen2 > gen1);

        // Late result from the previous generation must be dropped.
        assert!(aggregator
            .apply_update(snapshot_update(ProviderId::Codex, gen1, 2, 99.0))
            .is_none());

        // New generation result is accepted.
        let accepted = aggregator
            .apply_update(snapshot_update(ProviderId::Codex, gen2, 1, 40.0))
            .unwrap();
        let codex = accepted.provider(ProviderId::Codex).unwrap();
        assert_eq!(codex.windows[0].used_percent, Some(40.0));
    }

    #[test]
    fn aggregator_drops_updates_with_lower_or_duplicate_revision() {
        let mut aggregator = UsageAggregator::new(
            vec![(ProviderId::Codex, true)],
            ProviderId::REGISTERED.to_vec(),
        );
        let gen1 = aggregator.activate_generation(ProviderId::Codex, true);

        let rev2 = aggregator
            .apply_update(snapshot_update(ProviderId::Codex, gen1, 2, 30.0))
            .unwrap();
        let codex_rev2 = rev2.provider(ProviderId::Codex).unwrap();
        assert_eq!(codex_rev2.windows[0].used_percent, Some(30.0));

        // Lower and duplicate revisions are ignored.
        assert!(aggregator
            .apply_update(snapshot_update(ProviderId::Codex, gen1, 1, 90.0))
            .is_none());
        assert!(aggregator
            .apply_update(snapshot_update(ProviderId::Codex, gen1, 2, 95.0))
            .is_none());

        // Higher revision advances state and global revision.
        let rev3 = aggregator
            .apply_update(snapshot_update(ProviderId::Codex, gen1, 3, 35.0))
            .unwrap();
        assert!(rev3.revision > rev2.revision);
        let codex_rev3 = rev3.provider(ProviderId::Codex).unwrap();
        assert_eq!(codex_rev3.windows[0].used_percent, Some(35.0));
    }

    #[test]
    fn aggregator_disables_provider_and_ignores_late_worker_updates() {
        let mut aggregator = UsageAggregator::new(
            vec![(ProviderId::Codex, true), (ProviderId::Antigravity, false)],
            ProviderId::REGISTERED.to_vec(),
        );
        let gen1 = aggregator.activate_generation(ProviderId::Codex, true);
        aggregator
            .apply_update(snapshot_update(ProviderId::Codex, gen1, 1, 50.0))
            .unwrap();

        let _gen2 = aggregator.activate_generation(ProviderId::Codex, false);
        let disabled = aggregator.snapshot();
        let codex = disabled.provider(ProviderId::Codex).unwrap();
        assert!(!codex.enabled);
        assert_eq!(codex.connection, ConnectionState::Disabled);
        assert!(codex.windows.is_empty());

        // Late failure or snapshot from the old generation cannot resurrect disabled state.
        assert!(aggregator
            .apply_update(ProviderUpdate {
                provider: ProviderId::Codex,
                config_generation: gen1,
                revision: 2,
                kind: ProviderUpdateKind::Failure(ProviderFailure {
                    connection: ConnectionState::Error,
                    issue_code: UsageIssueCode::QueryFailed,
                    message: "late failure".to_string(),
                }),
            })
            .is_none());
        assert_eq!(
            aggregator
                .snapshot()
                .provider(ProviderId::Codex)
                .unwrap()
                .connection,
            ConnectionState::Disabled
        );
        assert_eq!(
            aggregator
                .snapshot()
                .provider(ProviderId::Antigravity)
                .unwrap()
                .connection,
            ConnectionState::Disabled
        );
    }

    #[test]
    fn disabled_codex_refresh_does_not_re_enable_and_refreshes_only_enabled_providers() {
        let path = unique_settings_path("refresh-enabled-only");
        let settings = SettingsStore::load(path.clone());
        let codex = FakeAdapterHandles::new(ProviderId::Codex, false);
        let agy = FakeAdapterHandles::new(ProviderId::Antigravity, true);
        let mut adapters: HashMap<ProviderId, Arc<dyn ProviderAdapter>> = HashMap::new();
        adapters.insert(ProviderId::Codex, codex.adapter);
        adapters.insert(ProviderId::Antigravity, agy.adapter);
        let (event_tx, event_rx) = mpsc::channel();
        let mut core = AggregatorCore::new(settings.clone(), Arc::new(adapters), event_tx);

        // Registered providers include Codex, Claude Code, and Antigravity.
        assert_eq!(
            core.snapshot()
                .providers
                .iter()
                .map(|provider| provider.provider)
                .collect::<Vec<_>>(),
            vec![
                ProviderId::Codex,
                ProviderId::ClaudeCode,
                ProviderId::Antigravity
            ]
        );

        core.run_initial_scans();
        assert!(!settings.provider(ProviderId::Codex).enabled);
        assert!(settings.provider(ProviderId::Antigravity).enabled);
        assert!(event_rx.recv_timeout(Duration::from_secs(2)).is_ok());
        assert_eq!(codex.run_count.load(Ordering::SeqCst), 0);
        assert_eq!(agy.run_count.load(Ordering::SeqCst), 1);

        // Refresh refreshes only running workers and never re-enables disabled Codex.
        core.handle_refresh();
        assert!(agy.refresh_rx.recv_timeout(Duration::from_secs(2)).is_ok());
        assert_eq!(agy.refresh_count.load(Ordering::SeqCst), 1);
        assert!(!settings.provider(ProviderId::Codex).enabled);
        assert_eq!(codex.run_count.load(Ordering::SeqCst), 0);
        assert!(!core.workers.contains_key(&ProviderId::Codex));

        // Clearing executable path on disabled Codex also keeps it disabled.
        settings
            .set_provider_executable(ProviderId::Codex, None)
            .unwrap();
        let reconciled = core.reconcile_provider(ProviderId::Codex);
        assert!(!settings.provider(ProviderId::Codex).enabled);
        assert_eq!(
            reconciled.provider(ProviderId::Codex).unwrap().connection,
            ConnectionState::Disabled
        );
        assert_eq!(codex.run_count.load(Ordering::SeqCst), 0);

        core.handle_shutdown();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn display_set_change_updates_every_layout_and_bumps_revision() {
        let mut aggregator = UsageAggregator::new(
            vec![(ProviderId::Codex, true), (ProviderId::Antigravity, true)],
            ProviderId::REGISTERED.to_vec(),
        );
        let codex_gen = aggregator.activate_generation(ProviderId::Codex, true);
        let agy_gen = aggregator.activate_generation(ProviderId::Antigravity, true);
        aggregator
            .apply_update(snapshot_update(ProviderId::Codex, codex_gen, 1, 20.0))
            .unwrap();
        let mut agy_window = sample_window("gemini-5h", 30.0);
        agy_window.id = namespaced_window_id(ProviderId::Antigravity, "gemini-5h");
        agy_window.provider = ProviderId::Antigravity;
        let both = aggregator
            .apply_update(ProviderUpdate {
                provider: ProviderId::Antigravity,
                config_generation: agy_gen,
                revision: 1,
                kind: ProviderUpdateKind::Snapshot {
                    windows: vec![agy_window.clone()],
                    fallback_active: false,
                    extra_usage: None,
                    featured_window_id: Some(agy_window.id),
                    observed_at: 1_000_000,
                    warning_code: None,
                    warning: None,
                },
            })
            .unwrap();

        assert!(both.layout.large.show_provider_chips);
        assert_eq!(both.layout.large.sections.len(), 2);
        assert_eq!(both.layout.small.width, 12.0 + 72.0 * 2.0 + 14.0);

        let filtered = aggregator.set_display_providers(vec![ProviderId::Antigravity]);
        assert!(filtered.revision > both.revision);
        assert!(filtered.layout.large.show_provider_chips);
        assert_eq!(
            filtered.layout.display_providers,
            vec![ProviderId::Antigravity]
        );
        assert_eq!(filtered.layout.large.sections.len(), 1);
        assert!(!filtered.layout.large.sections[0].show_header);
        assert_eq!(filtered.layout.small.width, 98.0);
        assert_eq!(
            filtered.layout.large.sections[0].provider,
            ProviderId::Antigravity
        );
    }

    #[test]
    fn enabled_codex_refresh_only_sends_refresh_without_modifying_settings() {
        let path = unique_settings_path("refresh-enabled-no-settings-write");
        let settings = SettingsStore::load(path.clone());
        let codex = FakeAdapterHandles::new(ProviderId::Codex, true);
        let mut adapters: HashMap<ProviderId, Arc<dyn ProviderAdapter>> = HashMap::new();
        adapters.insert(ProviderId::Codex, codex.adapter);
        let (event_tx, event_rx) = mpsc::channel();
        let mut core = AggregatorCore::new(settings.clone(), Arc::new(adapters), event_tx);

        core.run_initial_scans();
        assert!(settings.provider(ProviderId::Codex).enabled);
        assert!(event_rx.recv_timeout(Duration::from_secs(2)).is_ok());
        assert_eq!(codex.run_count.load(Ordering::SeqCst), 1);

        let settings_before = std::fs::read_to_string(&path).unwrap();
        // Remove the file to prove `handle_refresh` does not rewrite settings when already enabled.
        std::fs::remove_file(&path).unwrap();

        core.handle_refresh();
        assert!(codex
            .refresh_rx
            .recv_timeout(Duration::from_secs(2))
            .is_ok());
        assert_eq!(codex.refresh_count.load(Ordering::SeqCst), 1);
        assert_eq!(codex.run_count.load(Ordering::SeqCst), 1);
        assert!(!path.exists());
        assert!(settings_before.contains(r#""enabled": true"#));

        core.handle_shutdown();
    }

    #[test]
    fn pending_initial_scan_starts_in_starting_state_until_aggregator_scans() {
        let path = unique_settings_path("pending-initial-scan-starting");
        let settings = SettingsStore::load(path.clone());
        let codex = FakeAdapterHandles::new(ProviderId::Codex, false);
        let mut adapters: HashMap<ProviderId, Arc<dyn ProviderAdapter>> = HashMap::new();
        adapters.insert(ProviderId::Codex, codex.adapter);
        let (event_tx, _event_rx) = mpsc::channel();

        let mut core = AggregatorCore::new(settings.clone(), Arc::new(adapters), event_tx);
        // Before background initial scan runs, Codex displays Starting rather than Disabled.
        assert_eq!(
            core.snapshot()
                .provider(ProviderId::Codex)
                .unwrap()
                .connection,
            ConnectionState::Starting
        );
        assert_eq!(
            core.snapshot()
                .provider(ProviderId::Antigravity)
                .unwrap()
                .connection,
            ConnectionState::Disabled
        );

        let updates = core.run_initial_scans();
        assert_eq!(updates.len(), 1);
        assert_eq!(
            updates[0].provider(ProviderId::Codex).unwrap().connection,
            ConnectionState::Disabled
        );
        assert!(settings.provider(ProviderId::Codex).initial_scan_completed);
        assert!(!settings.provider(ProviderId::Codex).enabled);

        core.handle_shutdown();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn antigravity_initial_scan_runs_once_for_pending_v2_settings_and_never_rescans() {
        for detected in [true, false] {
            let path = unique_settings_path(&format!("agy-initial-scan-{detected}"));
            let phase1_v2 = r#"{
                "schemaVersion": 2,
                "providers": {
                    "codex": {
                        "enabled": true,
                        "executablePath": null,
                        "initialScanCompleted": true
                    },
                    "claude_code": {
                        "enabled": false,
                        "executablePath": null,
                        "initialScanCompleted": false
                    },
                    "antigravity": {
                        "enabled": false,
                        "executablePath": null,
                        "initialScanCompleted": false
                    }
                }
            }"#;
            std::fs::write(&path, phase1_v2).unwrap();

            let settings = SettingsStore::load(path.clone());
            let codex = FakeAdapterHandles::new(ProviderId::Codex, false);
            let agy = FakeAdapterHandles::new(ProviderId::Antigravity, detected);
            let mut adapters: HashMap<ProviderId, Arc<dyn ProviderAdapter>> = HashMap::new();
            adapters.insert(ProviderId::Codex, codex.adapter);
            adapters.insert(ProviderId::Antigravity, agy.adapter);
            let (event_tx, _event_rx) = mpsc::channel();
            let mut core = AggregatorCore::new(settings.clone(), Arc::new(adapters), event_tx);

            // Pending Antigravity scan shows Starting before scan executes.
            assert_eq!(
                core.snapshot()
                    .provider(ProviderId::Antigravity)
                    .unwrap()
                    .connection,
                ConnectionState::Starting
            );

            core.run_initial_scans();
            assert_eq!(codex.inspect_count.load(Ordering::SeqCst), 0);
            assert_eq!(agy.inspect_count.load(Ordering::SeqCst), 1);
            assert_eq!(settings.provider(ProviderId::Antigravity).enabled, detected);
            assert!(
                settings
                    .provider(ProviderId::Antigravity)
                    .initial_scan_completed
            );
            assert!(
                !settings
                    .provider(ProviderId::ClaudeCode)
                    .initial_scan_completed
            );
            assert_eq!(
                core.workers.contains_key(&ProviderId::Antigravity),
                detected
            );
            core.handle_shutdown();

            // Reloading persisted v2 settings must not re-scan Antigravity.
            let reloaded = SettingsStore::load(path.clone());
            let agy_reload = FakeAdapterHandles::new(ProviderId::Antigravity, !detected);
            let mut reload_adapters: HashMap<ProviderId, Arc<dyn ProviderAdapter>> = HashMap::new();
            reload_adapters.insert(ProviderId::Antigravity, agy_reload.adapter);
            let (reload_tx, _reload_rx) = mpsc::channel();
            let mut reload_core =
                AggregatorCore::new(reloaded.clone(), Arc::new(reload_adapters), reload_tx);
            reload_core.run_initial_scans();

            assert_eq!(agy_reload.inspect_count.load(Ordering::SeqCst), 0);
            assert_eq!(reloaded.provider(ProviderId::Antigravity).enabled, detected);
            reload_core.handle_shutdown();
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn provider_enable_disable_and_executable_changes_reconcile_worker_and_state() {
        let path = unique_settings_path("provider-ipc-reconcile");
        let settings = SettingsStore::load(path.clone());
        let agy = FakeAdapterHandles::new(ProviderId::Antigravity, false);
        let mut adapters: HashMap<ProviderId, Arc<dyn ProviderAdapter>> = HashMap::new();
        adapters.insert(ProviderId::Antigravity, agy.adapter);
        let (event_tx, event_rx) = mpsc::channel();
        let mut core = AggregatorCore::new(settings.clone(), Arc::new(adapters), event_tx);

        // Initial scan disables Antigravity.
        core.run_initial_scans();
        assert!(!settings.provider(ProviderId::Antigravity).enabled);
        assert_eq!(agy.run_count.load(Ordering::SeqCst), 0);

        // Enable Antigravity -> worker starts.
        settings
            .set_provider_enabled(ProviderId::Antigravity, true)
            .unwrap();
        let enabled_state = core.reconcile_provider(ProviderId::Antigravity);
        assert_eq!(
            enabled_state
                .provider(ProviderId::Antigravity)
                .unwrap()
                .connection,
            ConnectionState::Starting
        );
        assert!(core.workers.contains_key(&ProviderId::Antigravity));
        assert!(event_rx.recv_timeout(Duration::from_secs(2)).is_ok());
        assert_eq!(agy.run_count.load(Ordering::SeqCst), 1);

        // Set explicit executable path -> worker restarts with new path.
        let custom_path = PathBuf::from(r"C:\custom\agy.exe");
        settings
            .set_provider_executable(ProviderId::Antigravity, Some(custom_path.clone()))
            .unwrap();
        core.reconcile_provider(ProviderId::Antigravity);
        assert!(event_rx.recv_timeout(Duration::from_secs(2)).is_ok());
        assert_eq!(agy.run_count.load(Ordering::SeqCst), 2);
        assert_eq!(
            *agy.last_executable.lock().unwrap(),
            Some(custom_path.clone())
        );

        // Clear executable path -> path cleared and worker restarts with None.
        settings
            .set_provider_executable(ProviderId::Antigravity, None)
            .unwrap();
        core.reconcile_provider(ProviderId::Antigravity);
        assert!(event_rx.recv_timeout(Duration::from_secs(2)).is_ok());
        assert_eq!(agy.run_count.load(Ordering::SeqCst), 3);
        assert_eq!(*agy.last_executable.lock().unwrap(), None);

        // Disable Antigravity -> worker stops and state transitions to Disabled.
        settings
            .set_provider_enabled(ProviderId::Antigravity, false)
            .unwrap();
        let disabled_state = core.reconcile_provider(ProviderId::Antigravity);
        assert!(!core.workers.contains_key(&ProviderId::Antigravity));
        assert_eq!(
            disabled_state
                .provider(ProviderId::Antigravity)
                .unwrap()
                .connection,
            ConnectionState::Disabled
        );

        core.handle_shutdown();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn claude_initial_scan_sets_consent_required_without_spawning_worker_until_consented() {
        let path = unique_settings_path("claude-consent-lifecycle");
        let settings = SettingsStore::load(path.clone());
        let claude = FakeAdapterHandles::new(ProviderId::ClaudeCode, true);
        let mut adapters: HashMap<ProviderId, Arc<dyn ProviderAdapter>> = HashMap::new();
        adapters.insert(ProviderId::ClaudeCode, claude.adapter);
        let (event_tx, event_rx) = mpsc::channel();
        let mut core = AggregatorCore::new(settings.clone(), Arc::new(adapters), event_tx);

        // First-run scan detects Claude -> enabled = true, oauth_consent = false, ConsentRequired.
        // Worker runs only in statusLine IPC-listen mode (oauth_consent = false).
        let updates = core.run_initial_scans();
        assert_eq!(updates.len(), 1);
        assert!(settings.provider(ProviderId::ClaudeCode).enabled);
        assert!(!settings.provider(ProviderId::ClaudeCode).oauth_consent);
        assert_eq!(
            updates[0]
                .provider(ProviderId::ClaudeCode)
                .unwrap()
                .connection,
            ConnectionState::ConsentRequired
        );
        assert_eq!(
            updates[0]
                .provider(ProviderId::ClaudeCode)
                .unwrap()
                .issue_code,
            Some(UsageIssueCode::OAuthConsentRequired)
        );
        let initial_update = event_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(
            initial_update,
            AggregatorEvent::Update(ProviderUpdate {
                kind: ProviderUpdateKind::ConsentRequired,
                ..
            })
        ));
        assert_eq!(claude.run_count.load(Ordering::SeqCst), 1);

        // Granting OAuth consent restarts the Claude worker with OAuth enabled.
        settings
            .set_provider_oauth_consent(ProviderId::ClaudeCode, true)
            .unwrap();
        let consented = core.reconcile_provider(ProviderId::ClaudeCode);
        assert_eq!(
            consented
                .provider(ProviderId::ClaudeCode)
                .unwrap()
                .connection,
            ConnectionState::Starting
        );
        assert!(core.workers.contains_key(&ProviderId::ClaudeCode));
        let worker_update = event_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let old_generation = match worker_update {
            AggregatorEvent::Update(update) => update.config_generation,
            AggregatorEvent::Command(_) => panic!("expected worker update"),
        };
        assert_eq!(claude.run_count.load(Ordering::SeqCst), 2);

        // Revoking consent immediately restarts into ConsentRequired (statusLine-only) and bumps generation.
        settings
            .set_provider_oauth_consent(ProviderId::ClaudeCode, false)
            .unwrap();
        let revoked = core.reconcile_provider(ProviderId::ClaudeCode);
        assert_eq!(
            revoked.provider(ProviderId::ClaudeCode).unwrap().connection,
            ConnectionState::ConsentRequired
        );

        // Late snapshot from the pre-revocation worker generation must be ignored.
        assert!(core
            .apply_update(snapshot_update(
                ProviderId::ClaudeCode,
                old_generation,
                99,
                50.0,
            ))
            .is_none());
        assert_eq!(
            core.snapshot()
                .provider(ProviderId::ClaudeCode)
                .unwrap()
                .connection,
            ConnectionState::ConsentRequired
        );

        core.handle_shutdown();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn claude_initial_scan_disables_when_cli_not_found() {
        let path = unique_settings_path("claude-initial-scan-missing");
        let settings = SettingsStore::load(path.clone());
        let claude = FakeAdapterHandles::new(ProviderId::ClaudeCode, false);
        let mut adapters: HashMap<ProviderId, Arc<dyn ProviderAdapter>> = HashMap::new();
        adapters.insert(ProviderId::ClaudeCode, claude.adapter);
        let (event_tx, _event_rx) = mpsc::channel();
        let mut core = AggregatorCore::new(settings.clone(), Arc::new(adapters), event_tx);

        let updates = core.run_initial_scans();
        assert_eq!(updates.len(), 1);
        assert!(!settings.provider(ProviderId::ClaudeCode).enabled);
        assert_eq!(
            updates[0]
                .provider(ProviderId::ClaudeCode)
                .unwrap()
                .connection,
            ConnectionState::Disabled
        );
        assert_eq!(claude.run_count.load(Ordering::SeqCst), 0);

        core.handle_shutdown();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn hidden_scopes_filter_snapshot_and_preserve_raw_scope_catalog() {
        let mut aggregator = UsageAggregator::new(
            vec![(ProviderId::Antigravity, true)],
            ProviderId::REGISTERED.to_vec(),
        );
        let gen = aggregator.activate_generation(ProviderId::Antigravity, true);
        let gemini = UsageWindow {
            id: namespaced_window_id(ProviderId::Antigravity, "gemini-5h"),
            provider: ProviderId::Antigravity,
            scope: ScopeKind::ModelGroup,
            scope_label: Some("Gemini Models".to_string()),
            role: UsageWindowRole::Regular,
            used_percent: Some(20.0),
            remaining_percent: Some(80.0),
            window_duration_mins: Some(300),
            resets_at: Some(2_000_000),
            freshness: Freshness::Confirmed,
            observed_at: Some(1_000_000),
        };
        let third_party = UsageWindow {
            id: namespaced_window_id(ProviderId::Antigravity, "3p-5h"),
            provider: ProviderId::Antigravity,
            scope: ScopeKind::ModelGroup,
            scope_label: Some("Claude and GPT models".to_string()),
            role: UsageWindowRole::Regular,
            used_percent: Some(90.0),
            remaining_percent: Some(10.0),
            window_duration_mins: Some(300),
            resets_at: Some(2_000_000),
            freshness: Freshness::Confirmed,
            observed_at: Some(1_000_000),
        };
        let initial = aggregator
            .apply_update(ProviderUpdate {
                provider: ProviderId::Antigravity,
                config_generation: gen,
                revision: 1,
                kind: ProviderUpdateKind::Snapshot {
                    windows: vec![third_party.clone(), gemini.clone()],
                    fallback_active: false,
                    extra_usage: None,
                    featured_window_id: Some(third_party.id.clone()),
                    observed_at: 1_000_000,
                    warning_code: None,
                    warning: None,
                },
            })
            .unwrap();
        assert_eq!(
            initial
                .provider(ProviderId::Antigravity)
                .unwrap()
                .windows
                .len(),
            2
        );

        let mut hidden = HashMap::new();
        hidden.insert(
            ProviderId::Antigravity,
            vec!["Claude and GPT models".to_string()],
        );
        let filtered = aggregator.set_hidden_scopes(hidden);
        assert!(filtered.revision > initial.revision);
        let agy = filtered.provider(ProviderId::Antigravity).unwrap();
        assert_eq!(agy.windows.len(), 1);
        assert_eq!(agy.windows[0].id, gemini.id);

        // Raw catalog keeps both observed groups so Settings can still unhide Claude & GPT.
        let catalog = aggregator.scope_catalog();
        assert_eq!(
            catalog[&ProviderId::Antigravity].available_scopes,
            vec![
                "Claude and GPT models".to_string(),
                "Gemini Models".to_string()
            ]
        );
    }
}
