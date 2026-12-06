mod lane_popover;
#[cfg(windows)]
mod native_overlay;
mod overlay_model;
mod pace;
mod provider;
mod settings;
mod statusline;
mod usage;
mod usage_service;

#[cfg(windows)]
const OVERLAY_RENDERER_ENV_VAR: &str = "QUOTAPACER_OVERLAY_RENDERER";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OverlayRendererKind {
    #[cfg(windows)]
    NativeWindows,
    WebView,
}

fn resolve_overlay_renderer() -> OverlayRendererKind {
    #[cfg(windows)]
    {
        resolve_overlay_renderer_from_env(std::env::var(OVERLAY_RENDERER_ENV_VAR).ok().as_deref())
    }
    #[cfg(not(windows))]
    {
        OverlayRendererKind::WebView
    }
}

#[cfg(windows)]
fn resolve_overlay_renderer_from_env(value: Option<&str>) -> OverlayRendererKind {
    if value.is_some_and(|v| v.trim().eq_ignore_ascii_case("webview")) {
        OverlayRendererKind::WebView
    } else {
        OverlayRendererKind::NativeWindows
    }
}

pub(crate) fn notify_native_usage_changed(app: &tauri::AppHandle, usage: &UsageViewState) {
    #[cfg(windows)]
    native_overlay::notify_usage_changed(app, usage.clone());
    #[cfg(not(windows))]
    let _ = (app, usage);
}

pub(crate) fn notify_native_pace_changed(app: &tauri::AppHandle, pace: &PaceViewState) {
    #[cfg(windows)]
    native_overlay::notify_pace_changed(app, pace.clone());
    #[cfg(not(windows))]
    let _ = (app, pace);
}

use lane_popover::{LaneAnchor, LanePopover, LanePopoverContent, PopoverSide};
use pace::{PaceService, PaceViewState};
use provider::CliInfo;
use serde::{Deserialize, Serialize};
use settings::{
    effective_display_providers, validate_overlay_opacity, EditableSettings, Language,
    OverlayAppearanceSettings, OverlaySize, SettingsStore, StoredPosition,
};
use statusline::{StatusLineManager, StatusLineProfileView};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::menu::{
    CheckMenuItem, CheckMenuItemBuilder, Menu, MenuBuilder, MenuItem, MenuItemBuilder, Submenu,
    SubmenuBuilder,
};
use tauri::tray::TrayIconBuilder;
use tauri::webview::Color;
use tauri::{
    Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize, State,
    WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry,
};
use tauri_plugin_autostart::{Builder as AutostartBuilder, ManagerExt};
use usage::{ConnectionState, OverlayLayoutProjection, ProviderId, UsageIssueCode, UsageViewState};
use usage_service::UsageService;

struct AppState {
    usage: UsageService,
    pace: PaceService,
    settings: SettingsStore,
    statusline: StatusLineManager,
    appearance_preview: Mutex<OverlayAppearancePreviewController>,
    /// Until this instant, overlay resizes keep the top edge in place. Set when the
    /// user changes the display set from inside the overlay (header chips, context
    /// menu) so the header they just clicked does not jump away from the pointer.
    top_anchor_until: Mutex<Option<Instant>>,
    /// Lazy settings window lifecycle, race coordination, and pending deep-link section.
    settings_window: Mutex<SettingsWindowController>,
    #[cfg(windows)]
    renderer_kind: OverlayRendererKind,
    exiting: AtomicBool,
}

const TOP_ANCHOR_WINDOW: Duration = Duration::from_secs(2);

const SETTINGS_WINDOW_LABEL: &str = "settings";
const SETTINGS_WINDOW_WIDTH: f64 = 520.0;
const SETTINGS_WINDOW_HEIGHT: f64 = 660.0;
/// Logical gap between the overlay and the settings window placed beside it.
const SETTINGS_WINDOW_GAP: f64 = 12.0;
/// `--surface` (`#121419`): painted before the page loads so the first frame never flashes white.
const SETTINGS_SURFACE: Color = Color(0x12, 0x14, 0x19, 0xff);
impl AppState {
    fn arm_top_anchor(&self) {
        if let Ok(mut deadline) = self.top_anchor_until.lock() {
            *deadline = Some(Instant::now() + TOP_ANCHOR_WINDOW);
        }
    }

    fn top_anchor_active(&self) -> bool {
        self.top_anchor_until
            .lock()
            .ok()
            .and_then(|deadline| *deadline)
            .is_some_and(|deadline| Instant::now() <= deadline)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum OverlayAppearancePhase {
    Preview,
    Committed,
    Reverted,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct OverlayAppearance {
    overlay_opacity: u8,
}

impl From<OverlayAppearanceSettings> for OverlayAppearance {
    fn from(settings: OverlayAppearanceSettings) -> Self {
        Self {
            overlay_opacity: settings.overlay_opacity,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct OverlayAppearanceUpdate {
    appearance: OverlayAppearance,
    phase: OverlayAppearancePhase,
    update_id: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderDiscoveryInfo {
    provider: ProviderId,
    initial_scan_completed: bool,
    detected: bool,
    compatible: bool,
    version: Option<String>,
    detected_path: Option<String>,
    connection: ConnectionState,
    issue_code: Option<UsageIssueCode>,
    error_message: Option<String>,
    available_scopes: Vec<String>,
    has_base_windows: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsSession {
    session_id: u64,
    settings: EditableSettings,
    launch_at_login: bool,
    provider_discovery: Vec<ProviderDiscoveryInfo>,
}

#[derive(Clone, Copy, Debug)]
struct ActiveAppearancePreview {
    session_id: u64,
    latest_revision: u64,
    latest_language_revision: u64,
    appearance: OverlayAppearance,
    has_preview: bool,
}

#[derive(Debug, Default)]
struct OverlayAppearancePreviewController {
    latest_session_id: u64,
    latest_update_id: u64,
    active: Option<ActiveAppearancePreview>,
}

impl OverlayAppearancePreviewController {
    fn begin(
        &mut self,
        persisted_appearance: OverlayAppearance,
    ) -> (u64, Option<OverlayAppearanceUpdate>) {
        let should_revert = self
            .active
            .take()
            .map(|active| active.has_preview)
            .unwrap_or(false);
        let reverted = should_revert
            .then(|| self.next_update(persisted_appearance, OverlayAppearancePhase::Reverted));
        let session_id = self.next_session_id();
        self.active = Some(ActiveAppearancePreview {
            session_id,
            latest_revision: 0,
            latest_language_revision: 0,
            appearance: persisted_appearance,
            has_preview: false,
        });
        (session_id, reverted)
    }

    fn preview(
        &mut self,
        session_id: u64,
        revision: u64,
        overlay_opacity: u8,
    ) -> Option<OverlayAppearanceUpdate> {
        let appearance = {
            let accepted = self.active.as_mut().filter(|active| {
                active.session_id == session_id && revision > active.latest_revision
            });
            let active = accepted?;
            active.latest_revision = revision;
            active.appearance.overlay_opacity = overlay_opacity;
            active.has_preview = true;
            active.appearance
        };
        Some(self.next_update(appearance, OverlayAppearancePhase::Preview))
    }

    fn preview_language(&mut self, session_id: u64, revision: u64) -> bool {
        let Some(active) = self.active.as_mut().filter(|active| {
            active.session_id == session_id && revision > active.latest_language_revision
        }) else {
            return false;
        };
        active.latest_language_revision = revision;
        true
    }

    fn cancel(
        &mut self,
        session_id: u64,
        persisted_appearance: OverlayAppearance,
    ) -> Option<OverlayAppearanceUpdate> {
        let active = self
            .active
            .filter(|active| active.session_id == session_id)?;
        self.active = None;
        active
            .has_preview
            .then(|| self.next_update(persisted_appearance, OverlayAppearancePhase::Reverted))
    }

    fn cancel_active(
        &mut self,
        persisted_appearance: OverlayAppearance,
    ) -> (Option<OverlayAppearanceUpdate>, bool) {
        let Some(active) = self.active.take() else {
            return (None, false);
        };
        let reverted = active
            .has_preview
            .then(|| self.next_update(persisted_appearance, OverlayAppearancePhase::Reverted));
        (reverted, active.latest_language_revision > 0)
    }

    fn is_active(&self, session_id: u64) -> bool {
        self.active
            .map(|active| active.session_id == session_id)
            .unwrap_or(false)
    }

    fn commit_and_restart(
        &mut self,
        session_id: u64,
        appearance: OverlayAppearance,
    ) -> Option<(u64, OverlayAppearanceUpdate)> {
        if !self.is_active(session_id) {
            return None;
        }
        self.active = None;
        let update = self.next_update(appearance, OverlayAppearancePhase::Committed);
        let next_session_id = self.next_session_id();
        self.active = Some(ActiveAppearancePreview {
            session_id: next_session_id,
            latest_revision: 0,
            latest_language_revision: 0,
            appearance,
            has_preview: false,
        });
        Some((next_session_id, update))
    }

    fn effective(&self, persisted_appearance: OverlayAppearance) -> OverlayAppearanceUpdate {
        if let Some(active) = self.active.filter(|active| active.has_preview) {
            OverlayAppearanceUpdate {
                appearance: active.appearance,
                phase: OverlayAppearancePhase::Preview,
                update_id: self.latest_update_id,
            }
        } else {
            OverlayAppearanceUpdate {
                appearance: persisted_appearance,
                phase: OverlayAppearancePhase::Committed,
                update_id: self.latest_update_id,
            }
        }
    }

    fn next_session_id(&mut self) -> u64 {
        self.latest_session_id = self.latest_session_id.wrapping_add(1).max(1);
        self.latest_session_id
    }

    fn next_update(
        &mut self,
        appearance: OverlayAppearance,
        phase: OverlayAppearancePhase,
    ) -> OverlayAppearanceUpdate {
        self.latest_update_id = self.latest_update_id.wrapping_add(1).max(1);
        OverlayAppearanceUpdate {
            appearance,
            phase,
            update_id: self.latest_update_id,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingSettingsOpen {
    section: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
enum SettingsWindowPhase {
    #[default]
    Closed,
    Creating {
        generation: u64,
        cancel_requested: bool,
    },
    AwaitingReady {
        generation: u64,
    },
    Open {
        generation: u64,
    },
    Closing {
        generation: u64,
        reopen: Option<PendingSettingsOpen>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SettingsOpenAction {
    Ignore,
    Noop,
    Create { generation: u64 },
    FocusExisting { section: Option<String> },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SettingsBuildAction {
    None,
    WaitForReady,
    DestroyImmediately,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SettingsReadyAction {
    None,
    ShowAndFocus,
    Destroy { generation: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SettingsCloseAction {
    None,
    HideAndDestroy { generation: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SettingsNativeCloseAction {
    AllowClose,
    DelegateToFrontend,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SettingsDestroyedAction {
    None,
    Create { generation: u64 },
}

#[derive(Debug, Default)]
struct SettingsWindowController {
    phase: SettingsWindowPhase,
    next_generation: u64,
    pending_section: Option<String>,
}

impl SettingsWindowController {
    fn next_generation(&mut self) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        self.next_generation
    }

    fn request_open(&mut self, section: Option<String>, exiting: bool) -> SettingsOpenAction {
        if exiting {
            return SettingsOpenAction::Ignore;
        }
        match &mut self.phase {
            SettingsWindowPhase::Closed => {
                let generation = self.next_generation();
                self.pending_section = section;
                self.phase = SettingsWindowPhase::Creating {
                    generation,
                    cancel_requested: false,
                };
                SettingsOpenAction::Create { generation }
            }
            SettingsWindowPhase::Creating {
                cancel_requested, ..
            } => {
                *cancel_requested = false;
                self.pending_section = section;
                SettingsOpenAction::Noop
            }
            SettingsWindowPhase::AwaitingReady { .. } => {
                self.pending_section = section;
                SettingsOpenAction::Noop
            }
            SettingsWindowPhase::Open { .. } => {
                self.pending_section = section.clone();
                SettingsOpenAction::FocusExisting { section }
            }
            SettingsWindowPhase::Closing { reopen, .. } => {
                *reopen = Some(PendingSettingsOpen { section });
                SettingsOpenAction::Noop
            }
        }
    }

    fn take_section(&mut self) -> Option<String> {
        self.pending_section.take()
    }

    fn session_generation(&self) -> Option<u64> {
        match self.phase {
            SettingsWindowPhase::Creating {
                generation,
                cancel_requested: false,
            }
            | SettingsWindowPhase::AwaitingReady { generation }
            | SettingsWindowPhase::Open { generation } => Some(generation),
            _ => None,
        }
    }

    fn on_build_finished(
        &mut self,
        generation: u64,
        succeeded: bool,
        exiting: bool,
    ) -> SettingsBuildAction {
        if !succeeded {
            if matches!(
                self.phase,
                SettingsWindowPhase::Creating { generation: g, .. } if g == generation
            ) {
                self.phase = SettingsWindowPhase::Closed;
            }
            return SettingsBuildAction::None;
        }
        match self.phase {
            SettingsWindowPhase::Creating {
                generation: g,
                cancel_requested,
            } if g == generation => {
                if cancel_requested || exiting {
                    self.phase = SettingsWindowPhase::Closing {
                        generation: g,
                        reopen: None,
                    };
                    SettingsBuildAction::DestroyImmediately
                } else {
                    self.phase = SettingsWindowPhase::AwaitingReady { generation: g };
                    SettingsBuildAction::WaitForReady
                }
            }
            // `settings_window_ready` already ran before this thread reacquired the lock.
            SettingsWindowPhase::Open { generation: g }
            | SettingsWindowPhase::Closing { generation: g, .. }
                if g == generation =>
            {
                SettingsBuildAction::None
            }
            _ => SettingsBuildAction::DestroyImmediately,
        }
    }

    fn on_ready(&mut self, exiting: bool) -> SettingsReadyAction {
        match self.phase {
            SettingsWindowPhase::Creating {
                generation,
                cancel_requested,
            } => {
                if cancel_requested || exiting {
                    self.phase = SettingsWindowPhase::Closing {
                        generation,
                        reopen: None,
                    };
                    SettingsReadyAction::Destroy { generation }
                } else {
                    self.phase = SettingsWindowPhase::Open { generation };
                    SettingsReadyAction::ShowAndFocus
                }
            }
            SettingsWindowPhase::AwaitingReady { generation } => {
                if exiting {
                    self.phase = SettingsWindowPhase::Closing {
                        generation,
                        reopen: None,
                    };
                    SettingsReadyAction::Destroy { generation }
                } else {
                    self.phase = SettingsWindowPhase::Open { generation };
                    SettingsReadyAction::ShowAndFocus
                }
            }
            SettingsWindowPhase::Open { .. }
            | SettingsWindowPhase::Closing { .. }
            | SettingsWindowPhase::Closed => SettingsReadyAction::None,
        }
    }

    fn request_close(&mut self) -> SettingsCloseAction {
        match &mut self.phase {
            SettingsWindowPhase::Closed | SettingsWindowPhase::Closing { .. } => {
                SettingsCloseAction::None
            }
            SettingsWindowPhase::Creating {
                cancel_requested, ..
            } => {
                *cancel_requested = true;
                SettingsCloseAction::None
            }
            SettingsWindowPhase::AwaitingReady { generation }
            | SettingsWindowPhase::Open { generation } => {
                let generation = *generation;
                self.phase = SettingsWindowPhase::Closing {
                    generation,
                    reopen: None,
                };
                SettingsCloseAction::HideAndDestroy { generation }
            }
        }
    }

    fn on_native_close_requested(
        &mut self,
        generation: u64,
        exiting: bool,
    ) -> SettingsNativeCloseAction {
        if exiting {
            match self.phase {
                SettingsWindowPhase::Creating { generation: g, .. }
                | SettingsWindowPhase::AwaitingReady { generation: g }
                | SettingsWindowPhase::Open { generation: g }
                    if g == generation =>
                {
                    self.phase = SettingsWindowPhase::Closing {
                        generation: g,
                        reopen: None,
                    };
                }
                SettingsWindowPhase::Closing {
                    generation: g,
                    ref mut reopen,
                } if g == generation => {
                    *reopen = None;
                }
                _ => {}
            }
            return SettingsNativeCloseAction::AllowClose;
        }
        match &mut self.phase {
            SettingsWindowPhase::Open { generation: g } if *g == generation => {
                SettingsNativeCloseAction::DelegateToFrontend
            }
            SettingsWindowPhase::Creating {
                generation: g,
                cancel_requested,
            } if *g == generation => {
                *cancel_requested = true;
                SettingsNativeCloseAction::AllowClose
            }
            SettingsWindowPhase::AwaitingReady { generation: g } if *g == generation => {
                let g = *g;
                self.phase = SettingsWindowPhase::Closing {
                    generation: g,
                    reopen: None,
                };
                SettingsNativeCloseAction::AllowClose
            }
            _ => SettingsNativeCloseAction::AllowClose,
        }
    }

    fn on_destroyed(&mut self, generation: u64, exiting: bool) -> SettingsDestroyedAction {
        match std::mem::take(&mut self.phase) {
            SettingsWindowPhase::Closing {
                generation: g,
                reopen,
            } if g == generation => {
                if let (Some(pending), false) = (reopen, exiting) {
                    let next_gen = self.next_generation();
                    self.pending_section = pending.section;
                    self.phase = SettingsWindowPhase::Creating {
                        generation: next_gen,
                        cancel_requested: false,
                    };
                    SettingsDestroyedAction::Create {
                        generation: next_gen,
                    }
                } else {
                    self.phase = SettingsWindowPhase::Closed;
                    SettingsDestroyedAction::None
                }
            }
            SettingsWindowPhase::Creating { generation: g, .. }
            | SettingsWindowPhase::AwaitingReady { generation: g }
            | SettingsWindowPhase::Open { generation: g }
                if g == generation =>
            {
                self.phase = SettingsWindowPhase::Closed;
                SettingsDestroyedAction::None
            }
            other => {
                self.phase = other;
                SettingsDestroyedAction::None
            }
        }
    }

    fn reset_if_missing_open_window(
        &mut self,
        section: Option<String>,
        exiting: bool,
    ) -> SettingsOpenAction {
        if matches!(self.phase, SettingsWindowPhase::Open { .. }) {
            self.phase = SettingsWindowPhase::Closed;
        }
        self.request_open(section, exiting)
    }

    fn on_app_exit(&mut self) {
        match &mut self.phase {
            SettingsWindowPhase::Creating {
                cancel_requested, ..
            } => {
                *cancel_requested = true;
            }
            SettingsWindowPhase::Closing { reopen, .. } => {
                *reopen = None;
            }
            _ => {}
        }
    }
}

#[derive(Clone)]
struct SizeMenuItems {
    submenu: Submenu<Wry>,
    small: CheckMenuItem<Wry>,
    middle: CheckMenuItem<Wry>,
    large: CheckMenuItem<Wry>,
}

impl SizeMenuItems {
    fn sync(&self, selected: OverlaySize) -> tauri::Result<()> {
        self.small.set_checked(selected == OverlaySize::Small)?;
        self.middle.set_checked(selected == OverlaySize::Middle)?;
        self.large.set_checked(selected == OverlaySize::Large)?;
        Ok(())
    }

    fn sync_language(&self, language: Language) -> tauri::Result<()> {
        self.submenu
            .set_text(menu_text(language, "오버레이 크기", "Overlay size"))?;
        self.small.set_text(menu_text(language, "작게", "Small"))?;
        self.middle
            .set_text(menu_text(language, "보통", "Medium"))?;
        self.large.set_text(menu_text(language, "크게", "Large"))?;
        Ok(())
    }
}

struct ProviderMenuItems {
    submenu: Submenu<Wry>,
    codex: CheckMenuItem<Wry>,
    claude_code: CheckMenuItem<Wry>,
    antigravity: CheckMenuItem<Wry>,
    empty: MenuItem<Wry>,
    attached_enabled: Mutex<Option<Vec<ProviderId>>>,
}

impl ProviderMenuItems {
    fn item(&self, provider: ProviderId) -> &CheckMenuItem<Wry> {
        match provider {
            ProviderId::Codex => &self.codex,
            ProviderId::ClaudeCode => &self.claude_code,
            ProviderId::Antigravity => &self.antigravity,
        }
    }

    fn sync(&self, enabled: &[ProviderId], saved: &[ProviderId]) -> tauri::Result<()> {
        let effective = effective_display_providers(saved, enabled);
        for provider in ProviderId::REGISTERED {
            let item = self.item(provider);
            let visible = effective.contains(&provider);
            item.set_checked(visible)?;
            // The last visible provider cannot be hidden: grey it out instead of
            // letting a click silently bounce back.
            item.set_enabled(!(visible && effective.len() == 1))?;
        }

        let mut attached = self
            .attached_enabled
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if attached.as_deref() == Some(enabled) {
            return Ok(());
        }

        for item in self.submenu.items()? {
            let _ = self.submenu.remove(&item);
        }
        if enabled.is_empty() {
            self.submenu.append(&self.empty)?;
        } else {
            for &provider in enabled {
                match provider {
                    ProviderId::Codex => self.submenu.append(&self.codex)?,
                    ProviderId::ClaudeCode => self.submenu.append(&self.claude_code)?,
                    ProviderId::Antigravity => self.submenu.append(&self.antigravity)?,
                }
            }
        }
        *attached = Some(enabled.to_vec());
        Ok(())
    }

    fn sync_language(&self, language: Language) -> tauri::Result<()> {
        self.submenu
            .set_text(menu_text(language, "표시 대상", "Show on overlay"))?;
        self.empty.set_text(menu_text(
            language,
            "연결된 서비스 없음",
            "No connected services",
        ))?;
        Ok(())
    }
}

struct OverlayMenus {
    context: Menu<Wry>,
    tray_sizes: SizeMenuItems,
    context_sizes: SizeMenuItems,
    tray_providers: ProviderMenuItems,
    context_providers: ProviderMenuItems,
    tray_toggle: MenuItem<Wry>,
    tray_refresh: MenuItem<Wry>,
    tray_settings: MenuItem<Wry>,
    tray_quit: MenuItem<Wry>,
    context_refresh: MenuItem<Wry>,
    context_settings: MenuItem<Wry>,
    context_hide: MenuItem<Wry>,
    context_quit: MenuItem<Wry>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
struct OverlayMenuPosition {
    x: f64,
    y: f64,
}

fn validated_overlay_menu_position(
    position: Option<OverlayMenuPosition>,
) -> Option<LogicalPosition<f64>> {
    position
        .filter(|position| {
            position.x.is_finite()
                && position.y.is_finite()
                && position.x >= 0.0
                && position.y >= 0.0
        })
        .map(|position| LogicalPosition::new(position.x, position.y))
}

impl OverlayMenus {
    fn sync(&self, selected: OverlaySize) -> tauri::Result<()> {
        self.tray_sizes.sync(selected)?;
        self.context_sizes.sync(selected)
    }

    fn sync_providers(&self, enabled: &[ProviderId], saved: &[ProviderId]) -> tauri::Result<()> {
        self.tray_providers.sync(enabled, saved)?;
        self.context_providers.sync(enabled, saved)
    }

    fn sync_language(&self, language: Language) -> tauri::Result<()> {
        self.tray_sizes.sync_language(language)?;
        self.context_sizes.sync_language(language)?;
        self.tray_providers.sync_language(language)?;
        self.context_providers.sync_language(language)?;
        self.tray_toggle
            .set_text(menu_text(language, "표시/숨기기", "Show/Hide"))?;
        self.tray_refresh
            .set_text(menu_text(language, "새로고침", "Refresh"))?;
        self.tray_settings
            .set_text(menu_text(language, "설정", "Settings"))?;
        self.tray_quit
            .set_text(menu_text(language, "종료", "Quit"))?;
        self.context_refresh
            .set_text(menu_text(language, "새로고침", "Refresh"))?;
        self.context_settings
            .set_text(menu_text(language, "설정…", "Settings…"))?;
        self.context_hide
            .set_text(menu_text(language, "오버레이 숨기기", "Hide overlay"))?;
        self.context_quit
            .set_text(menu_text(language, "QuotaPacer 종료", "Quit QuotaPacer"))?;
        Ok(())
    }
}

pub(crate) fn sync_provider_menus(app: &tauri::AppHandle, usage: &UsageViewState) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let Some(menus) = app.try_state::<OverlayMenus>() else {
        return;
    };
    let enabled = enabled_providers_from_usage(usage);
    let _ = menus.sync_providers(&enabled, &state.settings.display_providers());
}

fn enabled_providers_from_settings(settings: &SettingsStore) -> Vec<ProviderId> {
    ProviderId::REGISTERED
        .into_iter()
        .filter(|&provider| settings.provider(provider).enabled)
        .collect()
}

fn enabled_providers_from_usage(usage: &UsageViewState) -> Vec<ProviderId> {
    ProviderId::REGISTERED
        .into_iter()
        .filter(|&provider| {
            usage
                .provider(provider)
                .map(|entry| entry.enabled)
                .unwrap_or(false)
        })
        .collect()
}

fn menu_text(language: Language, korean: &'static str, english: &'static str) -> &'static str {
    match language {
        Language::Ko => korean,
        Language::En => english,
    }
}

#[tauri::command]
fn get_usage_view(state: State<'_, AppState>) -> UsageViewState {
    state.usage.state()
}

#[tauri::command]
fn get_pace_state(state: State<'_, AppState>) -> PaceViewState {
    state.pace.state()
}

#[tauri::command]
fn get_language(state: State<'_, AppState>) -> Language {
    state.settings.language()
}

#[tauri::command]
fn clear_pace_history(state: State<'_, AppState>) -> Result<(), String> {
    state.pace.clear_history(&state.usage.state())
}

/// Opens settings, optionally scrolled to one section (e.g. `"weekly-plan"`).
#[tauri::command]
fn show_pace_settings(app: tauri::AppHandle, section: Option<String>) {
    show_settings_window(&app, section);
}

#[tauri::command]
fn take_settings_section(state: State<'_, AppState>) -> Option<String> {
    state
        .settings_window
        .lock()
        .ok()
        .and_then(|mut controller| controller.take_section())
}

/// Called from React `useLayoutEffect` once the settings shell and dark CSS
/// have committed, so the lazily created window is positioned and shown without
/// flashing an unstyled frame.
#[tauri::command]
fn settings_window_ready(app: tauri::AppHandle, window: WebviewWindow) {
    if window.label() != SETTINGS_WINDOW_LABEL {
        return;
    }
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let exiting = state.exiting.load(Ordering::SeqCst);
    let action = state
        .settings_window
        .lock()
        .map(|mut controller| controller.on_ready(exiting))
        .unwrap_or(SettingsReadyAction::None);
    match action {
        SettingsReadyAction::None => {}
        SettingsReadyAction::ShowAndFocus => {
            position_settings_window_beside_overlay(&app, &window);
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
        SettingsReadyAction::Destroy { generation } => {
            destroy_settings_window(&app, &window, generation);
        }
    }
}

/// Closes and destroys the settings window after the frontend finishes any
/// unsaved-changes confirmation, save, or session cancellation.
#[tauri::command]
fn close_settings_window(app: tauri::AppHandle, window: WebviewWindow) -> Result<(), String> {
    if window.label() != SETTINGS_WINDOW_LABEL {
        return Err("설정 창에서만 호출할 수 있습니다.".to_string());
    }
    let Some(state) = app.try_state::<AppState>() else {
        return Ok(());
    };
    let action = state
        .settings_window
        .lock()
        .map(|mut controller| controller.request_close())
        .unwrap_or(SettingsCloseAction::None);
    if let SettingsCloseAction::HideAndDestroy { generation } = action {
        destroy_settings_window(&app, &window, generation);
    }
    Ok(())
}

#[tauri::command]
fn refresh_usage(state: State<'_, AppState>) {
    state.usage.refresh();
}

#[tauri::command]
fn get_display_providers(state: State<'_, AppState>) -> Vec<ProviderId> {
    state.settings.display_providers()
}

/// Shows or hides one provider. Called by the Large header chips; the resize that
/// follows keeps the overlay's top edge fixed under the pointer.
#[tauri::command]
fn set_display_provider_visible(
    provider: ProviderId,
    visible: bool,
    app: tauri::AppHandle,
) -> Result<Vec<ProviderId>, String> {
    apply_display_provider_toggle(&app, provider, visible, true)
}

pub(crate) fn apply_display_provider_toggle(
    app: &tauri::AppHandle,
    provider: ProviderId,
    visible: bool,
    anchor_top: bool,
) -> Result<Vec<ProviderId>, String> {
    let state = app
        .try_state::<AppState>()
        .ok_or_else(|| "앱 상태를 찾을 수 없습니다.".to_string())?;
    let result = state
        .settings
        .set_display_provider_visible(provider, visible);
    let saved = state.settings.display_providers();
    if let Some(menus) = app.try_state::<OverlayMenus>() {
        // Always resync: a rejected toggle must restore the native check mark.
        let enabled = enabled_providers_from_settings(&state.settings);
        let _ = menus.sync_providers(&enabled, &saved);
    }
    let saved = result?;
    if anchor_top {
        state.arm_top_anchor();
    }
    state.usage.set_display_providers(saved.clone());
    lane_popover::close(app, true);
    #[cfg(windows)]
    native_overlay::notify_display_providers_changed(app, saved.clone());
    let _ = app.emit("ui://display-providers-changed", saved.clone());
    Ok(saved)
}

#[tauri::command]
fn get_provider_executable_preference(
    provider: ProviderId,
    state: State<'_, AppState>,
) -> Option<String> {
    state
        .settings
        .provider_executable(provider)
        .map(|path| path.to_string_lossy().into_owned())
}

#[tauri::command]
fn inspect_provider_cli(
    provider: ProviderId,
    path: Option<String>,
    state: State<'_, AppState>,
) -> Result<CliInfo, String> {
    let explicit = path
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    state.usage.inspect_cli(provider, explicit)
}

#[tauri::command]
fn set_provider_enabled(
    provider: ProviderId,
    enabled: bool,
    state: State<'_, AppState>,
    menus: State<'_, OverlayMenus>,
) -> Result<(), String> {
    state.settings.set_provider_enabled(provider, enabled)?;
    let enabled_list = enabled_providers_from_settings(&state.settings);
    let _ = menus.sync_providers(&enabled_list, &state.settings.display_providers());
    state.usage.config_changed(provider);
    Ok(())
}

#[tauri::command]
fn set_provider_oauth_consent(
    provider: ProviderId,
    consented: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state
        .settings
        .set_provider_oauth_consent(provider, consented)?;
    state.usage.config_changed(provider);
    Ok(())
}

#[tauri::command]
fn get_claude_statusline_state(state: State<'_, AppState>) -> Vec<StatusLineProfileView> {
    state.statusline.list_profiles()
}

#[tauri::command]
fn connect_claude_statusline(
    settings_path: String,
    state: State<'_, AppState>,
) -> Result<Vec<StatusLineProfileView>, String> {
    let trimmed = settings_path.trim();
    if trimmed.is_empty() {
        return Err("대상 settings.json 경로가 비어 있습니다.".to_string());
    }
    let path = PathBuf::from(trimmed);
    state.statusline.connect_profile(&path)?;
    Ok(state.statusline.list_profiles())
}

#[tauri::command]
fn disconnect_claude_statusline(
    settings_path: String,
    state: State<'_, AppState>,
) -> Result<Vec<StatusLineProfileView>, String> {
    let trimmed = settings_path.trim();
    if trimmed.is_empty() {
        return Err("대상 settings.json 경로가 비어 있습니다.".to_string());
    }
    let path = PathBuf::from(trimmed);
    state.statusline.disconnect_profile(&path)?;
    Ok(state.statusline.list_profiles())
}

#[tauri::command]
fn set_provider_executable(
    provider: ProviderId,
    path: String,
    state: State<'_, AppState>,
) -> Result<CliInfo, String> {
    let explicit_path = PathBuf::from(path);
    let cli = state
        .usage
        .inspect_cli(provider, Some(explicit_path.clone()))?;
    state
        .settings
        .set_provider_executable(provider, Some(explicit_path))?;
    state.usage.config_changed(provider);
    Ok(cli)
}

#[tauri::command]
fn clear_provider_executable(
    provider: ProviderId,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.settings.set_provider_executable(provider, None)?;
    state.usage.config_changed(provider);
    Ok(())
}

#[tauri::command]
fn get_overlay_size(state: State<'_, AppState>) -> OverlaySize {
    state.settings.overlay_size()
}

fn collect_provider_discovery(state: &AppState) -> Vec<ProviderDiscoveryInfo> {
    let usage = state.usage.state();
    std::thread::scope(|scope| {
        let probes = ProviderId::REGISTERED.map(|provider| {
            let usage = &usage;
            scope.spawn(move || {
                let saved = state.settings.provider(provider);
                let live = usage.provider(provider);
                let scope_info = state.usage.provider_scope_info(provider);
                let explicit = saved.executable_path.as_deref().map(PathBuf::from);
                let probe = state.usage.inspect_cli(provider, explicit);
                let (detected, compatible, version, detected_path) = match probe {
                    Ok(cli) => (true, true, Some(cli.version), Some(cli.path)),
                    Err(_) => (false, false, None, None),
                };
                ProviderDiscoveryInfo {
                    provider,
                    initial_scan_completed: saved.initial_scan_completed,
                    detected,
                    compatible,
                    version,
                    detected_path,
                    connection: live
                        .map(|entry| entry.connection)
                        .unwrap_or(ConnectionState::Disabled),
                    issue_code: live.and_then(|entry| entry.issue_code),
                    error_message: live.and_then(|entry| entry.error_message.clone()),
                    available_scopes: scope_info.available_scopes,
                    has_base_windows: scope_info.has_base_windows,
                }
            })
        });
        probes
            .into_iter()
            .map(|probe| probe.join().expect("provider discovery worker panicked"))
            .collect()
    })
}

#[tauri::command]
async fn begin_settings_session(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<SettingsSession, String> {
    const CLOSED: &str = "설정 창이 닫혔습니다.";
    let generation = state
        .settings_window
        .lock()
        .ok()
        .and_then(|controller| controller.session_generation())
        .ok_or_else(|| CLOSED.to_string())?;
    // CLI discovery launches subprocesses. Keep the UI thread responsive and
    // allow independent provider probes to run concurrently.
    let probe_app = app.clone();
    let provider_discovery = tauri::async_runtime::spawn_blocking(move || {
        collect_provider_discovery(&probe_app.state::<AppState>())
    })
    .await
    .map_err(|error| error.to_string())?;
    let settings = state.settings.editable_settings();
    let launch_at_login = launch_at_login_state(&app)?;
    let persisted_appearance = OverlayAppearance::from(state.settings.overlay_appearance());
    let (session_id, reverted) = {
        let controller = state
            .settings_window
            .lock()
            .map_err(|_| CLOSED.to_string())?;
        if controller.session_generation() != Some(generation)
            || state.exiting.load(Ordering::SeqCst)
        {
            return Err(CLOSED.to_string());
        }
        state
            .appearance_preview
            .lock()
            .map_err(|_| "오버레이 미리보기 상태를 잠글 수 없습니다.".to_string())?
            .begin(persisted_appearance)
    };
    if let Some(update) = reverted {
        emit_appearance_update(&app, update);
    }
    emit_language_update(&app, settings.language);
    Ok(SettingsSession {
        session_id,
        settings,
        launch_at_login,
        provider_discovery,
    })
}

fn launch_at_login_state(app: &tauri::AppHandle) -> Result<bool, String> {
    app.autolaunch()
        .is_enabled()
        .map_err(|error| format!("자동 시작 상태를 확인할 수 없습니다: {error}"))
}

fn apply_launch_at_login_change<Enable, Disable>(
    current: bool,
    desired: bool,
    enable: Enable,
    disable: Disable,
) -> Result<bool, String>
where
    Enable: FnOnce() -> Result<(), String>,
    Disable: FnOnce() -> Result<(), String>,
{
    if current == desired {
        return Ok(false);
    }
    if desired {
        enable()?;
    } else {
        disable()?;
    }
    Ok(true)
}

fn update_launch_at_login(
    app: &tauri::AppHandle,
    current: bool,
    desired: bool,
) -> Result<bool, String> {
    let manager = app.autolaunch();
    apply_launch_at_login_change(
        current,
        desired,
        || {
            manager
                .enable()
                .map_err(|error| format!("자동 시작을 등록할 수 없습니다: {error}"))
        },
        || {
            manager
                .disable()
                .map_err(|error| format!("자동 시작 등록을 해제할 수 없습니다: {error}"))
        },
    )
}

#[tauri::command]
fn preview_overlay_opacity(
    session_id: u64,
    revision: u64,
    overlay_opacity: u8,
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<OverlayAppearanceUpdate>, String> {
    validate_overlay_opacity(overlay_opacity)?;
    let update = state
        .appearance_preview
        .lock()
        .map_err(|_| "오버레이 미리보기 상태를 잠글 수 없습니다.".to_string())?
        .preview(session_id, revision, overlay_opacity);
    if let Some(update) = update {
        emit_appearance_update(&app, update);
    }
    Ok(update)
}

#[tauri::command]
fn preview_language(
    session_id: u64,
    revision: u64,
    language: Language,
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let accepted = state
        .appearance_preview
        .lock()
        .map_err(|_| "오버레이 미리보기 상태를 잠글 수 없습니다.".to_string())?
        .preview_language(session_id, revision);
    if accepted {
        emit_language_update(&app, language);
    }
    Ok(accepted)
}

#[tauri::command]
fn save_editable_settings(
    session_id: u64,
    settings: EditableSettings,
    launch_at_login: bool,
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    menus: State<'_, OverlayMenus>,
) -> Result<SettingsSession, String> {
    let mut preview = state
        .appearance_preview
        .lock()
        .map_err(|_| "오버레이 미리보기 상태를 잠글 수 없습니다.".to_string())?;
    if !preview.is_active(session_id) {
        return Err("설정 세션이 만료되었습니다. 설정 창을 다시 열어주세요.".to_string());
    }
    settings.validate()?;
    let previous_pace_settings = state.settings.pace_settings();
    let previous_language = state.settings.language();
    let previous_providers: Vec<(ProviderId, settings::ProviderSettings)> = ProviderId::REGISTERED
        .into_iter()
        .map(|provider| (provider, state.settings.provider(provider)))
        .collect();

    for draft in &settings.providers {
        let normalized_path = draft
            .executable_path
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let previous_path = previous_providers
            .iter()
            .find(|(id, _)| *id == draft.provider)
            .and_then(|(_, saved)| saved.executable_path.as_deref());
        if let Some(path) = normalized_path {
            if previous_path != Some(path) {
                state
                    .usage
                    .inspect_cli(draft.provider, Some(PathBuf::from(path)))?;
            }
        }
    }

    let previous_launch_at_login = launch_at_login_state(&app)?;
    let launch_at_login_changed =
        update_launch_at_login(&app, previous_launch_at_login, launch_at_login)?;
    let applied_launch_at_login = match launch_at_login_state(&app) {
        Ok(applied) if applied == launch_at_login => applied,
        Ok(applied) => {
            let rollback = launch_at_login_changed
                .then(|| update_launch_at_login(&app, applied, previous_launch_at_login));
            return match rollback {
                Some(Err(rollback_error)) => Err(format!(
                    "자동 시작 상태가 요청한 값으로 적용되지 않았고 복원에도 실패했습니다: {rollback_error}"
                )),
                _ => Err("자동 시작 상태가 요청한 값으로 적용되지 않았습니다.".to_string()),
            };
        }
        Err(read_error) => {
            let rollback = launch_at_login_changed
                .then(|| update_launch_at_login(&app, launch_at_login, previous_launch_at_login));
            return match rollback {
                Some(Err(rollback_error)) => Err(format!(
                    "{read_error} 이전 자동 시작 상태도 복원하지 못했습니다: {rollback_error}"
                )),
                _ => Err(read_error),
            };
        }
    };
    let saved = match state.settings.set_editable_settings(settings) {
        Ok(saved) => saved,
        Err(save_error) => {
            if launch_at_login_changed {
                if let Err(rollback_error) =
                    update_launch_at_login(&app, launch_at_login, previous_launch_at_login)
                {
                    return Err(format!(
                        "{save_error} 자동 시작 상태도 복원하지 못했습니다: {rollback_error}"
                    ));
                }
            }
            return Err(save_error);
        }
    };
    let saved_appearance = OverlayAppearance::from(state.settings.overlay_appearance());
    let (next_session_id, update) = preview
        .commit_and_restart(session_id, saved_appearance)
        .ok_or_else(|| "설정 세션이 만료되었습니다. 설정 창을 다시 열어주세요.".to_string())?;
    drop(preview);

    let mut changed_notification_providers = Vec::new();
    let mut providers_changed = false;
    let mut hidden_scopes_changed = false;
    for (provider, previous) in previous_providers {
        let current = state.settings.provider(provider);
        if previous.enabled != current.enabled
            || previous.executable_path != current.executable_path
            || previous.oauth_consent != current.oauth_consent
        {
            providers_changed = true;
            state.usage.config_changed(provider);
        }
        if previous.hidden_scopes != current.hidden_scopes {
            hidden_scopes_changed = true;
            changed_notification_providers.push(provider);
        } else if previous.notifications_enabled != current.notifications_enabled {
            changed_notification_providers.push(provider);
        }
    }
    if hidden_scopes_changed {
        state
            .usage
            .set_hidden_scopes(state.settings.hidden_scopes_map());
    }

    state.pace.settings_changed(
        &previous_pace_settings,
        &saved.pace_settings,
        &changed_notification_providers,
        &state.usage.state(),
    );
    emit_appearance_update(&app, update);
    if previous_language != saved.language {
        menus
            .sync_language(saved.language)
            .map_err(|error| error.to_string())?;
    }
    if providers_changed {
        let enabled = enabled_providers_from_settings(&state.settings);
        let saved_display = state.settings.display_providers();
        let _ = menus.sync_providers(&enabled, &saved_display);
        lane_popover::close(&app, true);
        #[cfg(windows)]
        native_overlay::notify_display_providers_changed(&app, saved_display.clone());
        let _ = app.emit("ui://display-providers-changed", saved_display);
    }
    #[cfg(windows)]
    native_overlay::notify_settings_saved(&app, &state.settings);
    emit_language_update(&app, saved.language);
    let provider_discovery = collect_provider_discovery(&state);
    Ok(SettingsSession {
        session_id: next_session_id,
        settings: saved,
        launch_at_login: applied_launch_at_login,
        provider_discovery,
    })
}

#[tauri::command]
fn cancel_settings_session(
    session_id: u64,
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let persisted_appearance = OverlayAppearance::from(state.settings.overlay_appearance());
    let persisted_language = state.settings.language();
    let mut preview = state
        .appearance_preview
        .lock()
        .map_err(|_| "오버레이 미리보기 상태를 잠글 수 없습니다.".to_string())?;
    if !preview.is_active(session_id) {
        return Ok(());
    }
    let update = preview.cancel(session_id, persisted_appearance);
    drop(preview);
    if let Some(update) = update {
        emit_appearance_update(&app, update);
    }
    emit_language_update(&app, persisted_language);
    Ok(())
}

#[tauri::command]
fn get_effective_overlay_appearance(
    state: State<'_, AppState>,
) -> Result<OverlayAppearanceUpdate, String> {
    let persisted_appearance = OverlayAppearance::from(state.settings.overlay_appearance());
    let preview = state
        .appearance_preview
        .lock()
        .map_err(|_| "오버레이 미리보기 상태를 잠글 수 없습니다.".to_string())?;
    Ok(preview.effective(persisted_appearance))
}

fn emit_appearance_update(app: &tauri::AppHandle, update: OverlayAppearanceUpdate) {
    #[cfg(windows)]
    native_overlay::notify_appearance_update(app, update);
    let _ = app.emit_to("main", "ui://overlay-appearance-updated", update);
}

fn emit_language_update(app: &tauri::AppHandle, language: Language) {
    #[cfg(windows)]
    native_overlay::notify_language_changed(app, language);
    let _ = app.emit_to("main", "ui://language-changed", language);
    let _ = app.emit_to(SETTINGS_WINDOW_LABEL, "ui://language-changed", language);
}

#[tauri::command]
fn show_overlay_context_menu(
    window: WebviewWindow,
    menus: State<'_, OverlayMenus>,
    position: Option<OverlayMenuPosition>,
) -> Result<(), String> {
    let window = window.as_ref().window();
    match validated_overlay_menu_position(position) {
        Some(position) => window.popup_menu_at(&menus.context, position),
        None => window.popup_menu(&menus.context),
    }
    .map_err(|error| error.to_string())
}

#[tauri::command]
fn set_overlay_layout(
    size: OverlaySize,
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let usage = state.usage.state();
    resize_overlay_window(&window, size, &usage.layout, state.top_anchor_active())
}

/// Opens (or moves/swaps) the Large lane popover under the clicked lane. Async so
/// creating the popover window on first use cannot deadlock the main thread.
#[tauri::command]
async fn show_lane_popover(
    app: tauri::AppHandle,
    window_id: String,
    anchor: LaneAnchor,
    height: f64,
) -> Result<(), String> {
    lane_popover::show(&app, window_id, anchor, height)
}

/// The popover webview rendered `request_id`; place and show it.
#[tauri::command]
fn lane_popover_ready(app: tauri::AppHandle, request_id: u64, height: f64) -> Result<(), String> {
    lane_popover::ready(&app, request_id, height)
}

/// Read by the popover webview on mount (a show sent before it loaded is not lost).
#[tauri::command]
fn get_lane_popover_request(app: tauri::AppHandle) -> Option<LanePopoverContent> {
    lane_popover::content(&app)
}

/// The overlay closed its open lane (chevron, `Esc`, drag, lane gone).
#[tauri::command]
fn hide_lane_popover(app: tauri::AppHandle) {
    lane_popover::close(&app, false);
}

/// The popover closed itself (`Esc` inside it): the overlay clears its lane.
#[tauri::command]
fn close_lane_popover(app: tauri::AppHandle) {
    lane_popover::close(&app, true);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let renderer_kind = resolve_overlay_renderer();
    let context = tauri::generate_context!();
    #[cfg(windows)]
    let context = {
        let mut context = context;
        if renderer_kind == OverlayRendererKind::NativeWindows {
            let main = context
                .config_mut()
                .app
                .windows
                .iter_mut()
                .find(|window| window.label == "main")
                .expect("main overlay window configuration");
            main.create = false;
        }
        context
    };

    tauri::Builder::default()
        .plugin(AutostartBuilder::new().app_name("QuotaPacer").build())
        .plugin(tauri_plugin_single_instance::init(
            |app, _arguments, _cwd| {
                show_main_window(app);
            },
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .on_menu_event(|app, event| handle_menu_event(app, event.id().as_ref()))
        .setup(move |app| {
            let config_dir = app.path().app_config_dir()?;
            let config_path = config_dir.join("settings.json");
            let settings = SettingsStore::load(config_path);
            let pace = PaceService::new(
                app.handle().clone(),
                settings.clone(),
                config_dir.join("pace-history.json"),
            );
            let statusline_app = app.handle().clone();
            let statusline =
                StatusLineManager::new(config_dir.clone()).with_on_change(move |manager| {
                    let settings_visible = statusline_app
                        .get_webview_window(SETTINGS_WINDOW_LABEL)
                        .and_then(|window| window.is_visible().ok())
                        .unwrap_or(false);
                    if settings_visible {
                        let _ = statusline_app.emit_to(
                            SETTINGS_WINDOW_LABEL,
                            "statusline://updated",
                            manager.list_profiles(),
                        );
                    }
                });
            let statusline_startup = statusline.clone();
            std::thread::Builder::new()
                .name("statusline-startup-sync".to_string())
                .spawn(move || statusline_startup.startup_sync_and_repair())
                .ok();
            let usage = UsageService::start(
                app.handle().clone(),
                settings.clone(),
                pace.clone(),
                statusline.clone(),
                config_dir,
            );
            let initial_usage = usage.state();
            #[cfg(windows)]
            let initial_pace = pace.state();
            app.manage(AppState {
                usage,
                pace,
                settings: settings.clone(),
                statusline,
                appearance_preview: Mutex::new(OverlayAppearancePreviewController::default()),
                top_anchor_until: Mutex::new(None),
                settings_window: Mutex::new(SettingsWindowController::default()),
                #[cfg(windows)]
                renderer_kind,
                exiting: AtomicBool::new(false),
            });

            let enabled_providers = enabled_providers_from_usage(&initial_usage);
            let menus = setup_menus(
                app,
                settings.overlay_size(),
                &enabled_providers,
                &settings.display_providers(),
                settings.language(),
            )?;
            app.manage(menus);
            app.manage(LanePopover::default());
            match renderer_kind {
                #[cfg(windows)]
                OverlayRendererKind::NativeWindows => {
                    let controller = native_overlay::NativeOverlayController::init(
                        app.handle(),
                        &settings,
                        initial_usage,
                        initial_pace,
                    )
                    .map_err(std::io::Error::other)?;
                    app.manage(controller);
                }
                OverlayRendererKind::WebView => {
                    if let Some(window) = app.get_webview_window("main") {
                        let max_work_area_height =
                            window.current_monitor().ok().flatten().map(|monitor| {
                                monitor.work_area().size.height as f64 / monitor.scale_factor()
                            });
                        let (width, height) = overlay_dimensions(
                            settings.overlay_size(),
                            &initial_usage.layout,
                            max_work_area_height,
                        );
                        window.set_size(LogicalSize::new(width, height))?;
                        position_window(&window, &settings);
                        install_window_handlers(&window);
                        window.show()?;
                        let _ = app.emit_to(
                            "main",
                            "ui://overlay-size-changed",
                            settings.overlay_size(),
                        );
                        let _ = app.emit_to(
                            "main",
                            "ui://display-providers-changed",
                            settings.display_providers(),
                        );
                        let _ = app.emit_to("main", "ui://language-changed", settings.language());
                        let _ = app.emit_to("main", "usage://view-changed", initial_usage.clone());
                    }
                    let popover_app = app.handle().clone();
                    std::thread::Builder::new()
                        .name("lane-popover-prewarm".to_string())
                        .spawn(move || {
                            std::thread::sleep(Duration::from_millis(1200));
                            let exiting = popover_app
                                .try_state::<AppState>()
                                .map(|state| state.exiting.load(Ordering::SeqCst))
                                .unwrap_or(true);
                            if !exiting {
                                lane_popover::prewarm(&popover_app);
                            }
                        })
                        .ok();
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_usage_view,
            get_pace_state,
            get_language,
            clear_pace_history,
            show_pace_settings,
            take_settings_section,
            settings_window_ready,
            close_settings_window,
            show_lane_popover,
            lane_popover_ready,
            get_lane_popover_request,
            hide_lane_popover,
            close_lane_popover,
            refresh_usage,
            get_display_providers,
            set_display_provider_visible,
            get_provider_executable_preference,
            inspect_provider_cli,
            set_provider_enabled,
            set_provider_oauth_consent,
            get_claude_statusline_state,
            connect_claude_statusline,
            disconnect_claude_statusline,
            set_provider_executable,
            clear_provider_executable,
            get_overlay_size,
            begin_settings_session,
            preview_overlay_opacity,
            preview_language,
            save_editable_settings,
            cancel_settings_session,
            get_effective_overlay_appearance,
            show_overlay_context_menu,
            set_overlay_layout
        ])
        .run(context)
        .expect("error while running QuotaPacer");
}

fn build_provider_submenu(
    app: &tauri::App,
    prefix: &str,
    enabled: &[ProviderId],
    saved: &[ProviderId],
    language: Language,
) -> tauri::Result<(Submenu<Wry>, ProviderMenuItems)> {
    let effective = effective_display_providers(saved, enabled);
    let lone = effective.len() == 1;
    let build_item = |provider: ProviderId| {
        let visible = effective.contains(&provider);
        CheckMenuItemBuilder::with_id(
            format!("{prefix}-provider-{}", provider.as_str()),
            provider.display_name(),
        )
        .checked(visible)
        .enabled(!(visible && lone))
        .build(app)
    };
    let codex = build_item(ProviderId::Codex)?;
    let claude_code = build_item(ProviderId::ClaudeCode)?;
    let antigravity = build_item(ProviderId::Antigravity)?;
    let empty = MenuItemBuilder::with_id(
        format!("{prefix}-provider-empty"),
        menu_text(language, "연결된 서비스 없음", "No connected services"),
    )
    .enabled(false)
    .build(app)?;

    let mut builder = SubmenuBuilder::new(app, menu_text(language, "표시 대상", "Show on overlay"));
    if enabled.is_empty() {
        builder = builder.item(&empty);
    } else {
        for &provider in enabled {
            match provider {
                ProviderId::Codex => {
                    builder = builder.item(&codex);
                }
                ProviderId::ClaudeCode => {
                    builder = builder.item(&claude_code);
                }
                ProviderId::Antigravity => {
                    builder = builder.item(&antigravity);
                }
            }
        }
    }
    let submenu = builder.build()?;
    Ok((
        submenu.clone(),
        ProviderMenuItems {
            submenu,
            codex,
            claude_code,
            antigravity,
            empty,
            attached_enabled: Mutex::new(Some(enabled.to_vec())),
        },
    ))
}

fn build_size_submenu(
    app: &tauri::App,
    prefix: &str,
    selected: OverlaySize,
    language: Language,
) -> tauri::Result<(Submenu<Wry>, SizeMenuItems)> {
    let small = CheckMenuItemBuilder::with_id(
        format!("{prefix}-size-small"),
        menu_text(language, "작게", "Small"),
    )
    .checked(selected == OverlaySize::Small)
    .build(app)?;
    let middle = CheckMenuItemBuilder::with_id(
        format!("{prefix}-size-middle"),
        menu_text(language, "보통", "Medium"),
    )
    .checked(selected == OverlaySize::Middle)
    .build(app)?;
    let large = CheckMenuItemBuilder::with_id(
        format!("{prefix}-size-large"),
        menu_text(language, "크게", "Large"),
    )
    .checked(selected == OverlaySize::Large)
    .build(app)?;
    let submenu = SubmenuBuilder::new(app, menu_text(language, "오버레이 크기", "Overlay size"))
        .items(&[&small, &middle, &large])
        .build()?;

    Ok((
        submenu.clone(),
        SizeMenuItems {
            submenu,
            small,
            middle,
            large,
        },
    ))
}

fn setup_menus(
    app: &mut tauri::App,
    selected: OverlaySize,
    enabled_providers: &[ProviderId],
    display_providers: &[ProviderId],
    language: Language,
) -> tauri::Result<OverlayMenus> {
    let (tray_size_menu, tray_sizes) = build_size_submenu(app, "tray", selected, language)?;
    let (tray_provider_menu, tray_providers) =
        build_provider_submenu(app, "tray", enabled_providers, display_providers, language)?;
    let tray_toggle = MenuItemBuilder::with_id(
        "tray-toggle",
        menu_text(language, "표시/숨기기", "Show/Hide"),
    )
    .build(app)?;
    let tray_refresh =
        MenuItemBuilder::with_id("tray-refresh", menu_text(language, "새로고침", "Refresh"))
            .build(app)?;
    let tray_pace_settings = MenuItemBuilder::with_id(
        "tray-pace-settings",
        menu_text(language, "설정", "Settings"),
    )
    .build(app)?;
    let tray_quit =
        MenuItemBuilder::with_id("tray-quit", menu_text(language, "종료", "Quit")).build(app)?;
    let tray_menu = MenuBuilder::new(app)
        .items(&[
            &tray_toggle,
            &tray_refresh,
            &tray_size_menu,
            &tray_provider_menu,
            &tray_pace_settings,
            &tray_quit,
        ])
        .build()?;

    let (context_size_menu, context_sizes) =
        build_size_submenu(app, "context", selected, language)?;
    let (context_provider_menu, context_providers) = build_provider_submenu(
        app,
        "context",
        enabled_providers,
        display_providers,
        language,
    )?;
    let context_refresh = MenuItemBuilder::with_id(
        "context-refresh",
        menu_text(language, "새로고침", "Refresh"),
    )
    .build(app)?;
    let context_pace_settings = MenuItemBuilder::with_id(
        "context-pace-settings",
        menu_text(language, "설정…", "Settings…"),
    )
    .build(app)?;
    let context_hide = MenuItemBuilder::with_id(
        "context-hide",
        menu_text(language, "오버레이 숨기기", "Hide overlay"),
    )
    .build(app)?;
    let context_quit = MenuItemBuilder::with_id(
        "context-quit",
        menu_text(language, "QuotaPacer 종료", "Quit QuotaPacer"),
    )
    .build(app)?;
    let context = MenuBuilder::new(app)
        .items(&[&context_size_menu, &context_provider_menu])
        .separator()
        .items(&[&context_refresh, &context_pace_settings, &context_hide])
        .separator()
        .item(&context_quit)
        .build()?;

    let mut builder = TrayIconBuilder::with_id("main-tray")
        .tooltip("QuotaPacer")
        .menu(&tray_menu)
        .show_menu_on_left_click(false);
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(OverlayMenus {
        context,
        tray_sizes,
        context_sizes,
        tray_providers,
        context_providers,
        tray_toggle,
        tray_refresh,
        tray_settings: tray_pace_settings,
        tray_quit,
        context_refresh,
        context_settings: context_pace_settings,
        context_hide,
        context_quit,
    })
}

fn handle_menu_event(app: &tauri::AppHandle, id: &str) {
    if let Some(size) = overlay_size_from_menu_id(id) {
        select_overlay_size(app, size);
        return;
    }
    if let Some((provider, from_overlay)) = display_provider_from_menu_id(id) {
        toggle_display_provider_from_menu(app, provider, from_overlay);
        return;
    }

    match id {
        "tray-toggle" => toggle_main_window(app),
        "tray-refresh" | "context-refresh" => {
            if let Some(state) = app.try_state::<AppState>() {
                state.usage.refresh();
            }
        }
        id if is_pace_settings_menu_id(id) => show_settings_window(app, None),
        "context-hide" => {
            lane_popover::close(app, true);
            #[cfg(windows)]
            if is_native_overlay(app) {
                native_overlay::hide_main(app);
                return;
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.hide();
            }
        }
        "tray-quit" | "context-quit" => quit_app(app),
        _ => {}
    }
}

fn is_pace_settings_menu_id(id: &str) -> bool {
    matches!(id, "tray-pace-settings" | "context-pace-settings")
}

fn overlay_size_from_menu_id(id: &str) -> Option<OverlaySize> {
    match id {
        "tray-size-small" | "context-size-small" => Some(OverlaySize::Small),
        "tray-size-middle" | "context-size-middle" => Some(OverlaySize::Middle),
        "tray-size-large" | "context-size-large" => Some(OverlaySize::Large),
        _ => None,
    }
}

/// Maps a display-set menu id to its provider and whether it came from the overlay's
/// own context menu (which, like the header chips, keeps the top edge anchored).
fn display_provider_from_menu_id(id: &str) -> Option<(ProviderId, bool)> {
    let (prefix, provider) = id.split_once("-provider-")?;
    let from_overlay = match prefix {
        "tray" => false,
        "context" => true,
        _ => return None,
    };
    let provider = ProviderId::REGISTERED
        .into_iter()
        .find(|candidate| candidate.as_str() == provider)?;
    Some((provider, from_overlay))
}

fn toggle_display_provider_from_menu(
    app: &tauri::AppHandle,
    provider: ProviderId,
    from_overlay: bool,
) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let enabled = enabled_providers_from_settings(&state.settings);
    let visible_now = effective_display_providers(&state.settings.display_providers(), &enabled)
        .contains(&provider);
    let _ = apply_display_provider_toggle(app, provider, !visible_now, from_overlay);
}

fn quit_app(app: &tauri::AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.exiting.store(true, Ordering::SeqCst);
        if let Ok(mut controller) = state.settings_window.lock() {
            controller.on_app_exit();
        }
        state.usage.shutdown();
    }
    app.exit(0);
}

fn select_overlay_size(app: &tauri::AppHandle, size: OverlaySize) {
    let layout = if let Some(state) = app.try_state::<AppState>() {
        let _ = state.settings.set_overlay_size(size);
        Some(state.usage.state().layout)
    } else {
        None
    };
    if let Some(menus) = app.try_state::<OverlayMenus>() {
        let _ = menus.sync(size);
    }
    lane_popover::close(app, true);
    #[cfg(windows)]
    if is_native_overlay(app) {
        native_overlay::notify_size_changed(app, size);
        return;
    }
    if let (Some(window), Some(layout)) = (app.get_webview_window("main"), layout) {
        let _ = resize_overlay_window(&window, size, &layout, false);
    }
    let _ = app.emit("ui://overlay-size-changed", size);
}

fn overlay_dimensions(
    size: OverlaySize,
    layout: &OverlayLayoutProjection,
    max_work_area_height: Option<f64>,
) -> (f64, f64) {
    let (width, height) = match size {
        OverlaySize::Small => (layout.small.width, layout.small.height),
        OverlaySize::Middle => (layout.middle.width, layout.middle.height),
        OverlaySize::Large => (layout.large.width, layout.large.height),
    };
    let bounded_height = match max_work_area_height {
        Some(work_height) if work_height.is_finite() && work_height > 0.0 => {
            height.min(work_height)
        }
        _ => height,
    };
    (width, bounded_height)
}

fn resize_overlay_window(
    window: &WebviewWindow,
    size: OverlaySize,
    layout: &OverlayLayoutProjection,
    anchor_top: bool,
) -> Result<(), String> {
    let old_position = window.outer_position().ok();
    let old_size = window.outer_size().ok();
    let monitor = window.current_monitor().ok().flatten();
    let max_work_area_height = monitor
        .as_ref()
        .map(|monitor| monitor.work_area().size.height as f64 / monitor.scale_factor());
    let (width, height) = overlay_dimensions(size, layout, max_work_area_height);

    window
        .set_size(LogicalSize::new(width, height))
        .map_err(|error| error.to_string())?;

    if let (Some(position), Some(old_size), Some(monitor), Ok(new_size)) =
        (old_position, old_size, monitor, window.outer_size())
    {
        let adjusted = if anchor_top {
            top_anchored_position(
                monitor.work_area().position,
                monitor.work_area().size,
                position,
                old_size,
                new_size,
            )
        } else {
            anchored_position(
                monitor.work_area().position,
                monitor.work_area().size,
                position,
                old_size,
                new_size,
            )
        };
        window
            .set_position(adjusted)
            .map_err(|error| error.to_string())?;
    }

    Ok(())
}

fn anchored_position(
    work_position: PhysicalPosition<i32>,
    work_size: PhysicalSize<u32>,
    window_position: PhysicalPosition<i32>,
    old_size: PhysicalSize<u32>,
    new_size: PhysicalSize<u32>,
) -> PhysicalPosition<i32> {
    PhysicalPosition::new(
        anchored_axis(
            work_position.x,
            work_size.width,
            window_position.x,
            old_size.width,
            new_size.width,
        ),
        anchored_axis(
            work_position.y,
            work_size.height,
            window_position.y,
            old_size.height,
            new_size.height,
        ),
    )
}

/// Keeps the top edge (and the nearest horizontal edge) fixed while the height
/// changes, then clamps into the work area so a growing board near the bottom of
/// the screen moves up only as far as it must.
fn top_anchored_position(
    work_position: PhysicalPosition<i32>,
    work_size: PhysicalSize<u32>,
    window_position: PhysicalPosition<i32>,
    old_size: PhysicalSize<u32>,
    new_size: PhysicalSize<u32>,
) -> PhysicalPosition<i32> {
    let work_top = i64::from(work_position.y);
    let max_top =
        (work_top + i64::from(work_size.height) - i64::from(new_size.height)).max(work_top);
    PhysicalPosition::new(
        anchored_axis(
            work_position.x,
            work_size.width,
            window_position.x,
            old_size.width,
            new_size.width,
        ),
        i64::from(window_position.y).clamp(work_top, max_top) as i32,
    )
}

fn anchored_axis(
    work_start: i32,
    work_length: u32,
    window_start: i32,
    old_length: u32,
    new_length: u32,
) -> i32 {
    let work_start = i64::from(work_start);
    let work_end = work_start + i64::from(work_length);
    let window_start = i64::from(window_start);
    let old_end = window_start + i64::from(old_length);
    let distance_from_start = (window_start - work_start).abs();
    let distance_from_end = (work_end - old_end).abs();
    let anchored_start = if distance_from_end < distance_from_start {
        old_end - i64::from(new_length)
    } else {
        window_start
    };
    let max_start = (work_end - i64::from(new_length)).max(work_start);

    anchored_start.clamp(work_start, max_start) as i32
}

fn install_window_handlers(window: &WebviewWindow) {
    let handle = window.app_handle().clone();
    let window_for_event = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            let should_exit = handle
                .try_state::<AppState>()
                .map(|state| state.exiting.load(Ordering::SeqCst))
                .unwrap_or(false);
            if !should_exit {
                api.prevent_close();
                lane_popover::close(&handle, true);
                let _ = window_for_event.hide();
            }
        }
        WindowEvent::Focused(focused) => {
            lane_popover::on_focus_changed(&handle, PopoverSide::Main, *focused);
        }
        WindowEvent::Moved(position) => {
            // The popover is drawn against the overlay's lanes: dragging closes it.
            if lane_popover::is_open(&handle) {
                lane_popover::close(&handle, true);
            }
            if !should_persist_window_position(window_for_event.is_minimized().unwrap_or(false)) {
                return;
            }
            if let Some(state) = handle.try_state::<AppState>() {
                let _ = state.settings.set_window_position(StoredPosition {
                    x: position.x,
                    y: position.y,
                });
            }
        }
        _ => {}
    });
}

fn install_settings_window_handlers(window: &WebviewWindow, generation: u64) {
    let handle = window.app_handle().clone();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            let Some(state) = handle.try_state::<AppState>() else {
                return;
            };
            let exiting = state.exiting.load(Ordering::SeqCst);
            let action = state
                .settings_window
                .lock()
                .map(|mut controller| controller.on_native_close_requested(generation, exiting))
                .unwrap_or(SettingsNativeCloseAction::AllowClose);
            if action == SettingsNativeCloseAction::DelegateToFrontend {
                api.prevent_close();
                let _ = handle.emit_to(SETTINGS_WINDOW_LABEL, "ui://settings-close-requested", ());
            }
        }
        WindowEvent::Destroyed => {
            handle_settings_window_destroyed(&handle, generation);
        }
        _ => {}
    });
}

fn destroy_settings_window(app: &tauri::AppHandle, window: &WebviewWindow, generation: u64) {
    let _ = window.hide();
    if window.destroy().is_err() && app.get_webview_window(SETTINGS_WINDOW_LABEL).is_none() {
        handle_settings_window_destroyed(app, generation);
    }
}

fn handle_settings_window_destroyed(app: &tauri::AppHandle, generation: u64) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let persisted_appearance = OverlayAppearance::from(state.settings.overlay_appearance());
    let persisted_language = state.settings.language();
    let (reverted, had_language_preview) = state
        .appearance_preview
        .lock()
        .map(|mut preview| preview.cancel_active(persisted_appearance))
        .unwrap_or((None, false));
    if let Some(update) = reverted {
        emit_appearance_update(app, update);
    }
    if had_language_preview {
        emit_language_update(app, persisted_language);
    }

    let exiting = state.exiting.load(Ordering::SeqCst);
    let action = state
        .settings_window
        .lock()
        .map(|mut controller| controller.on_destroyed(generation, exiting))
        .unwrap_or(SettingsDestroyedAction::None);
    if let SettingsDestroyedAction::Create {
        generation: next_generation,
    } = action
    {
        spawn_settings_window_creation(app, next_generation);
    }
}

fn spawn_settings_window_creation(app: &tauri::AppHandle, generation: u64) {
    let app_for_thread = app.clone();
    let spawn_result = std::thread::Builder::new()
        .name("settings-window-create".to_string())
        .spawn(move || {
            let Some(state) = app_for_thread.try_state::<AppState>() else {
                return;
            };
            if state.exiting.load(Ordering::SeqCst) {
                if let Ok(mut controller) = state.settings_window.lock() {
                    controller.on_build_finished(generation, false, true);
                }
                return;
            }
            let Some(config) = app_for_thread
                .config()
                .app
                .windows
                .iter()
                .find(|window| window.label == SETTINGS_WINDOW_LABEL)
            else {
                if let Ok(mut controller) = state.settings_window.lock() {
                    controller.on_build_finished(generation, false, false);
                }
                return;
            };
            let result =
                WebviewWindowBuilder::from_config(&app_for_thread, config).and_then(|builder| {
                    builder
                        .visible(false)
                        .background_color(SETTINGS_SURFACE)
                        .build()
                });
            let exiting = state.exiting.load(Ordering::SeqCst);
            match result {
                Ok(window) => {
                    install_settings_window_handlers(&window, generation);
                    let action = state
                        .settings_window
                        .lock()
                        .map(|mut controller| {
                            controller.on_build_finished(generation, true, exiting)
                        })
                        .unwrap_or(SettingsBuildAction::DestroyImmediately);
                    if action == SettingsBuildAction::DestroyImmediately {
                        destroy_settings_window(&app_for_thread, &window, generation);
                    }
                }
                Err(error) => {
                    eprintln!("[QuotaPacer] settings window creation failed: {error}");
                    if let Ok(mut controller) = state.settings_window.lock() {
                        controller.on_build_finished(generation, false, exiting);
                    }
                }
            }
        });
    if spawn_result.is_err() {
        if let Some(state) = app.try_state::<AppState>() {
            let exiting = state.exiting.load(Ordering::SeqCst);
            if let Ok(mut controller) = state.settings_window.lock() {
                controller.on_build_finished(generation, false, exiting);
            }
        }
    }
}

fn position_window(window: &WebviewWindow, settings: &SettingsStore) {
    let Ok(monitors) = window.available_monitors() else {
        return;
    };
    let Ok(window_size) = window.outer_size() else {
        return;
    };

    if let Some(stored) = settings.window_position() {
        if let Some(monitor) = monitors.iter().find(|monitor| {
            let position = &monitor.work_area().position;
            let size = &monitor.work_area().size;
            stored.x >= position.x
                && stored.y >= position.y
                && stored.x < position.x + size.width as i32
                && stored.y < position.y + size.height as i32
        }) {
            let position = &monitor.work_area().position;
            let size = &monitor.work_area().size;
            let max_x = position.x + size.width as i32 - window_size.width as i32;
            let max_y = position.y + size.height as i32 - window_size.height as i32;
            let x = stored.x.clamp(position.x, max_x.max(position.x));
            let y = stored.y.clamp(position.y, max_y.max(position.y));
            let _ = window.set_position(PhysicalPosition::new(x, y));
            return;
        }
    }

    if let Ok(Some(monitor)) = window.primary_monitor() {
        let scale = monitor.scale_factor();
        let margin = (16.0 * scale).round() as i32;
        let position = &monitor.work_area().position;
        let size = &monitor.work_area().size;
        let x = position.x + size.width as i32 - window_size.width as i32 - margin;
        let y = position.y + margin;
        let _ = window.set_position(PhysicalPosition::new(x, y));
    }
}

#[cfg(windows)]
fn is_native_overlay(app: &tauri::AppHandle) -> bool {
    app.try_state::<AppState>()
        .is_some_and(|state| state.renderer_kind == OverlayRendererKind::NativeWindows)
}

fn toggle_main_window(app: &tauri::AppHandle) {
    #[cfg(windows)]
    if is_native_overlay(app) {
        native_overlay::toggle_main(app);
        return;
    }
    if let Some(window) = app.get_webview_window("main") {
        let is_visible = window.is_visible().unwrap_or(false);
        let is_minimized = window.is_minimized().unwrap_or(false);
        if should_hide_main_window(is_visible, is_minimized) {
            lane_popover::close(app, true);
            let _ = window.hide();
        } else {
            reveal_main_window(app, &window);
        }
    }
}

fn show_main_window(app: &tauri::AppHandle) {
    #[cfg(windows)]
    if is_native_overlay(app) {
        native_overlay::show_main(app);
        return;
    }
    if let Some(window) = app.get_webview_window("main") {
        reveal_main_window(app, &window);
    }
}

fn reveal_main_window(app: &tauri::AppHandle, window: &WebviewWindow) {
    let _ = window.show();
    let _ = window.unminimize();
    if let Some(state) = app.try_state::<AppState>() {
        position_window(window, &state.settings);
    }
    let _ = window.set_focus();
}

fn should_hide_main_window(is_visible: bool, is_minimized: bool) -> bool {
    is_visible && !is_minimized
}

fn should_persist_window_position(is_minimized: bool) -> bool {
    !is_minimized
}

/// Opens the settings window, lazily creating it if needed and optionally
/// revealing one section. An already open window keeps its position and only
/// scrolls to the section and takes focus.
fn show_settings_window(app: &tauri::AppHandle, section: Option<String>) {
    // e.g. the popover's `Weekly plan ↗`: settings takes focus, the popover goes.
    lane_popover::close(app, true);
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let exiting = state.exiting.load(Ordering::SeqCst);
    let action = state
        .settings_window
        .lock()
        .map(|mut controller| controller.request_open(section.clone(), exiting))
        .unwrap_or(SettingsOpenAction::Ignore);
    match action {
        SettingsOpenAction::Ignore | SettingsOpenAction::Noop => {}
        SettingsOpenAction::Create { generation } => {
            spawn_settings_window_creation(app, generation);
        }
        SettingsOpenAction::FocusExisting { section } => {
            if let Some(window) = app.get_webview_window(SETTINGS_WINDOW_LABEL) {
                let was_visible = window.is_visible().unwrap_or(false);
                if !was_visible {
                    position_settings_window_beside_overlay(app, &window);
                }
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
                if let Some(section) = section {
                    let _ = app.emit_to(SETTINGS_WINDOW_LABEL, "ui://settings-focus", section);
                }
                if !was_visible {
                    let _ = app.emit_to(SETTINGS_WINDOW_LABEL, "ui://settings-opened", ());
                }
            } else {
                let retry = state
                    .settings_window
                    .lock()
                    .map(|mut controller| {
                        controller.reset_if_missing_open_window(
                            section,
                            state.exiting.load(Ordering::SeqCst),
                        )
                    })
                    .unwrap_or(SettingsOpenAction::Ignore);
                if let SettingsOpenAction::Create { generation } = retry {
                    spawn_settings_window_creation(app, generation);
                }
            }
        }
    }
}

fn position_settings_window_beside_overlay(app: &tauri::AppHandle, settings: &WebviewWindow) {
    #[cfg(windows)]
    let native_info = app
        .try_state::<std::sync::Arc<native_overlay::NativeOverlayController>>()
        .and_then(|ctrl| ctrl.main_window_rect());
    #[cfg(not(windows))]
    let native_info: Option<(
        PhysicalPosition<i32>,
        PhysicalSize<u32>,
        Option<tauri::Monitor>,
    )> = None;

    let overlay = app.get_webview_window("main").filter(|window| {
        window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false)
    });
    let monitor = native_info
        .as_ref()
        .and_then(|(_, _, monitor)| monitor.clone())
        .or_else(|| {
            overlay
                .as_ref()
                .and_then(|window| window.current_monitor().ok().flatten())
        })
        .or_else(|| settings.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        return;
    };
    let work_position = monitor.work_area().position;
    let work_size = monitor.work_area().size;
    let scale = monitor.scale_factor();

    // 520×660 by default, but never taller than the work area (e.g. 1080p @150%).
    let height = SETTINGS_WINDOW_HEIGHT.min(work_size.height as f64 / scale);
    let target = LogicalSize::new(SETTINGS_WINDOW_WIDTH, height);
    let _ = settings.set_min_size(Some(target));
    let _ = settings.set_size(target);

    let Ok(settings_size) = settings.outer_size() else {
        return;
    };
    let overlay_rect = native_info.map(|(pos, size, _)| (pos, size)).or_else(|| {
        overlay.and_then(|window| Some((window.outer_position().ok()?, window.outer_size().ok()?)))
    });
    let gap = (SETTINGS_WINDOW_GAP * scale).round() as i32;
    let _ = settings.set_position(settings_window_position_beside_overlay(
        overlay_rect,
        work_position,
        work_size,
        settings_size,
        gap,
    ));
}

/// Places the settings window on the side of the overlay with more horizontal room,
/// top-aligned with it, fully inside the work area. Without a visible overlay it is
/// centered in the work area.
fn settings_window_position_beside_overlay(
    overlay: Option<(PhysicalPosition<i32>, PhysicalSize<u32>)>,
    work_position: PhysicalPosition<i32>,
    work_size: PhysicalSize<u32>,
    window_size: PhysicalSize<u32>,
    gap: i32,
) -> PhysicalPosition<i32> {
    let work_left = i64::from(work_position.x);
    let work_top = i64::from(work_position.y);
    let work_width = i64::from(work_size.width);
    let work_height = i64::from(work_size.height);
    let window_width = i64::from(window_size.width);
    let window_height = i64::from(window_size.height);
    let gap = i64::from(gap);

    let (x, y) = match overlay {
        Some((position, size)) => {
            let overlay_left = i64::from(position.x);
            let overlay_right = overlay_left + i64::from(size.width);
            let room_left = overlay_left - work_left;
            let room_right = work_left + work_width - overlay_right;
            let x = if room_right >= room_left {
                overlay_right + gap
            } else {
                overlay_left - gap - window_width
            };
            (x, i64::from(position.y))
        }
        None => (
            work_left + (work_width - window_width) / 2,
            work_top + (work_height - window_height) / 2,
        ),
    };
    let max_left = (work_left + work_width - window_width).max(work_left);
    let max_top = (work_top + work_height - window_height).max(work_top);
    PhysicalPosition::new(
        x.clamp(work_left, max_left) as i32,
        y.clamp(work_top, max_top) as i32,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        anchored_position, apply_launch_at_login_change, display_provider_from_menu_id,
        is_pace_settings_menu_id, overlay_dimensions, overlay_size_from_menu_id,
        settings_window_position_beside_overlay, should_hide_main_window,
        should_persist_window_position, top_anchored_position, validated_overlay_menu_position,
        OverlayAppearance, OverlayAppearancePhase, OverlayAppearancePreviewController,
        OverlayMenuPosition, SettingsBuildAction, SettingsCloseAction, SettingsDestroyedAction,
        SettingsNativeCloseAction, SettingsOpenAction, SettingsReadyAction,
        SettingsWindowController, SettingsWindowPhase,
    };
    use crate::settings::OverlaySize;
    use crate::usage::{
        project_overlay_layout, ConnectionState, Freshness, OverlayLayoutProjection, ProviderId,
        ProviderUsageState, ScopeKind, UsageWindow, UsageWindowRole,
    };
    use tauri::{PhysicalPosition, PhysicalSize};

    fn appearance(overlay_opacity: u8) -> OverlayAppearance {
        OverlayAppearance { overlay_opacity }
    }

    fn usage_window(id: &str, duration_minutes: i64) -> UsageWindow {
        UsageWindow {
            id: format!("codex/{id}"),
            provider: ProviderId::Codex,
            scope: ScopeKind::Account,
            scope_label: None,
            role: UsageWindowRole::Regular,
            used_percent: Some(0.0),
            remaining_percent: Some(100.0),
            window_duration_mins: Some(duration_minutes),
            resets_at: Some(2_000_000),
            freshness: Freshness::Confirmed,
            observed_at: Some(1_000_000),
        }
    }

    fn reserve_window(id: &str, duration_minutes: i64) -> UsageWindow {
        UsageWindow {
            id: format!("codex/{id}"),
            provider: ProviderId::Codex,
            scope: ScopeKind::Account,
            scope_label: Some("gpt-reserve".to_string()),
            role: UsageWindowRole::FallbackReserve,
            used_percent: Some(0.0),
            remaining_percent: Some(100.0),
            window_duration_mins: Some(duration_minutes),
            resets_at: Some(2_000_000),
            freshness: Freshness::Confirmed,
            observed_at: Some(1_000_000),
        }
    }

    fn codex_layout(windows: Vec<UsageWindow>, fallback_active: bool) -> OverlayLayoutProjection {
        let providers = if windows.is_empty() {
            vec![ProviderUsageState::disabled(ProviderId::Codex)]
        } else {
            vec![ProviderUsageState {
                provider: ProviderId::Codex,
                enabled: true,
                connection: ConnectionState::Ready,
                windows,
                fallback_active,
                extra_usage: None,
                featured_window_id: None,
                last_successful_at: Some(1_000_000),
                issue_code: None,
                error_message: None,
            }]
        };
        project_overlay_layout(&providers, &ProviderId::REGISTERED)
    }

    #[test]
    fn launch_at_login_change_runs_only_the_required_os_action() {
        let mut enabled = 0;
        let mut disabled = 0;

        assert!(!apply_launch_at_login_change(
            false,
            false,
            || {
                enabled += 1;
                Ok(())
            },
            || {
                disabled += 1;
                Ok(())
            },
        )
        .unwrap());
        assert_eq!((enabled, disabled), (0, 0));

        assert!(apply_launch_at_login_change(
            false,
            true,
            || {
                enabled += 1;
                Ok(())
            },
            || {
                disabled += 1;
                Ok(())
            },
        )
        .unwrap());
        assert_eq!((enabled, disabled), (1, 0));

        assert!(apply_launch_at_login_change(
            true,
            false,
            || {
                enabled += 1;
                Ok(())
            },
            || {
                disabled += 1;
                Ok(())
            },
        )
        .unwrap());
        assert_eq!((enabled, disabled), (1, 1));
    }

    #[test]
    fn launch_at_login_change_surfaces_registration_failures() {
        let error =
            apply_launch_at_login_change(false, true, || Err("등록 실패".to_string()), || Ok(()))
                .unwrap_err();

        assert_eq!(error, "등록 실패");
    }

    #[test]
    fn main_window_minimum_never_clamps_the_smallest_overlay() {
        // The OS enforces minWidth/minHeight, so they must not exceed Small N=1.
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let main = config["app"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|window| window["label"] == "main")
            .unwrap();
        let smallest = crate::usage::SMALL_PADDING
            + crate::usage::SMALL_CELL_WIDTH
            + crate::usage::SMALL_MENU_GUTTER;
        assert!(main["minWidth"].as_f64().unwrap() <= smallest);
        assert!(main["minHeight"].as_f64().unwrap() <= crate::usage::SMALL_HEIGHT);
    }

    #[test]
    fn collapsed_dimensions_follow_the_selected_information_density() {
        let weekly = codex_layout(vec![usage_window("weekly", 7 * 24 * 60)], false);
        assert_eq!(
            overlay_dimensions(OverlaySize::Small, &weekly, None),
            (98.0, 56.0)
        );
        assert_eq!(
            overlay_dimensions(OverlaySize::Middle, &weekly, None),
            (300.0, 72.0)
        );
        assert_eq!(
            overlay_dimensions(OverlaySize::Large, &weekly, None),
            (360.0, 92.0)
        );
    }

    #[test]
    fn large_layout_uses_uniform_lanes_and_bounds_its_height() {
        let short = usage_window("five-hours", 300);
        let weekly = usage_window("weekly", 7 * 24 * 60);
        for windows in [vec![short.clone()], vec![weekly.clone()]] {
            assert_eq!(
                overlay_dimensions(OverlaySize::Large, &codex_layout(windows, false), None),
                (360.0, 92.0)
            );
        }
        assert_eq!(
            overlay_dimensions(
                OverlaySize::Large,
                &codex_layout(vec![short.clone(), weekly.clone()], false),
                None
            ),
            (360.0, 136.0)
        );
        let twelve_short = codex_layout(vec![short; 12], false);
        assert_eq!(
            overlay_dimensions(OverlaySize::Large, &twelve_short, None),
            (360.0, 520.0)
        );
        // Monitor work area height caps Large height below 520px when smaller.
        assert_eq!(
            overlay_dimensions(OverlaySize::Large, &twelve_short, Some(380.0)),
            (360.0, 380.0)
        );
        assert_eq!(
            overlay_dimensions(OverlaySize::Large, &codex_layout(vec![], false), None),
            (360.0, 240.0)
        );
    }

    #[test]
    fn large_layout_treats_luna_reserve_and_exhausted_regular_windows_as_compact_rows() {
        let regular = usage_window("weekly", 7 * 24 * 60);
        let reserve = reserve_window("gpt-reserve:primary", 7 * 24 * 60);
        assert_eq!(
            overlay_dimensions(
                OverlaySize::Large,
                &codex_layout(vec![regular.clone(), reserve.clone()], false),
                None
            ),
            (360.0, 112.0)
        );

        let exhausted = UsageWindow {
            used_percent: Some(100.0),
            remaining_percent: Some(0.0),
            ..regular
        };
        assert_eq!(
            overlay_dimensions(
                OverlaySize::Large,
                &codex_layout(vec![exhausted, reserve], true),
                None
            ),
            (360.0, 112.0)
        );
    }

    #[test]
    fn tray_and_context_menu_ids_select_the_same_sizes_and_providers() {
        assert_eq!(
            overlay_size_from_menu_id("tray-size-small"),
            Some(OverlaySize::Small)
        );
        assert_eq!(
            overlay_size_from_menu_id("context-size-small"),
            Some(OverlaySize::Small)
        );
        assert_eq!(
            overlay_size_from_menu_id("tray-size-large"),
            Some(OverlaySize::Large)
        );
        assert_eq!(overlay_size_from_menu_id("context-refresh"), None);

        assert_eq!(
            display_provider_from_menu_id("tray-provider-codex"),
            Some((ProviderId::Codex, false))
        );
        assert_eq!(
            display_provider_from_menu_id("tray-provider-claude_code"),
            Some((ProviderId::ClaudeCode, false))
        );
        assert_eq!(
            display_provider_from_menu_id("context-provider-claude_code"),
            Some((ProviderId::ClaudeCode, true))
        );
        assert_eq!(
            display_provider_from_menu_id("context-provider-antigravity"),
            Some((ProviderId::Antigravity, true))
        );
        assert_eq!(display_provider_from_menu_id("tray-provider-auto"), None);
        assert_eq!(display_provider_from_menu_id("tray-provider-empty"), None);
        assert_eq!(display_provider_from_menu_id("other-provider-codex"), None);
    }

    #[test]
    fn tray_and_context_menus_open_the_same_pace_settings_window() {
        assert!(is_pace_settings_menu_id("tray-pace-settings"));
        assert!(is_pace_settings_menu_id("context-pace-settings"));
        assert!(!is_pace_settings_menu_id("tray-refresh"));
        assert!(!is_pace_settings_menu_id("tray-pace-detail"));
    }

    #[test]
    fn overlay_menu_position_accepts_logical_coordinates_and_rejects_invalid_values() {
        let position =
            validated_overlay_menu_position(Some(OverlayMenuPosition { x: 244.0, y: 34.0 }))
                .unwrap();
        assert_eq!((position.x, position.y), (244.0, 34.0));

        for position in [
            OverlayMenuPosition { x: -1.0, y: 0.0 },
            OverlayMenuPosition {
                x: f64::NAN,
                y: 0.0,
            },
            OverlayMenuPosition {
                x: 0.0,
                y: f64::INFINITY,
            },
        ] {
            assert!(validated_overlay_menu_position(Some(position)).is_none());
        }
        assert!(validated_overlay_menu_position(None).is_none());
    }

    #[test]
    fn appearance_preview_rejects_stale_sessions_and_revisions() {
        let persisted = appearance(100);
        let mut controller = OverlayAppearancePreviewController::default();
        let (first_session, _) = controller.begin(persisted);
        let first = controller.preview(first_session, 1, 70).unwrap();
        assert_eq!(first.phase, OverlayAppearancePhase::Preview);
        assert_eq!(first.appearance, appearance(70));
        assert!(controller.preview(first_session, 1, 60).is_none());

        let (second_session, reverted) = controller.begin(persisted);
        let reverted = reverted.unwrap();
        assert_eq!(reverted.phase, OverlayAppearancePhase::Reverted);
        assert_eq!(reverted.appearance, persisted);
        assert!(controller.preview(first_session, 2, 50).is_none());
        assert!(controller.preview(second_session, 1, 65).is_some());
    }

    #[test]
    fn language_preview_rejects_stale_sessions_and_revisions() {
        let persisted = appearance(100);
        let mut controller = OverlayAppearancePreviewController::default();
        let (first_session, _) = controller.begin(persisted);

        assert!(controller.preview_language(first_session, 1));
        assert!(!controller.preview_language(first_session, 1));

        let (second_session, _) = controller.begin(persisted);
        assert!(!controller.preview_language(first_session, 2));
        assert!(controller.preview_language(second_session, 1));
    }

    #[test]
    fn appearance_preview_commit_restarts_with_a_new_session() {
        let persisted = appearance(100);
        let saved = appearance(65);
        let mut controller = OverlayAppearancePreviewController::default();
        let (session, _) = controller.begin(persisted);
        let preview = controller.preview(session, 1, 65).unwrap();
        let (next_session, committed) = controller.commit_and_restart(session, saved).unwrap();

        assert!(next_session > session);
        assert!(committed.update_id > preview.update_id);
        assert_eq!(committed.phase, OverlayAppearancePhase::Committed);
        assert_eq!(committed.appearance, saved);
        assert_eq!(controller.effective(saved).appearance, saved);
        assert!(controller.preview(session, 2, 50).is_none());
    }

    #[test]
    fn appearance_preview_cancel_restores_the_persisted_value() {
        let persisted = appearance(100);
        let preview = appearance(40);
        let mut controller = OverlayAppearancePreviewController::default();
        let (session, _) = controller.begin(persisted);
        controller.preview(session, 1, 40).unwrap();
        assert_eq!(
            controller.effective(persisted),
            super::OverlayAppearanceUpdate {
                appearance: preview,
                phase: OverlayAppearancePhase::Preview,
                update_id: 1,
            }
        );
        let reverted = controller.cancel(session, persisted).unwrap();

        assert_eq!(reverted.appearance, persisted);
        assert_eq!(reverted.phase, OverlayAppearancePhase::Reverted);
        assert_eq!(controller.effective(persisted).appearance, persisted);
    }

    #[test]
    fn resize_preserves_the_nearest_work_area_edges() {
        let work_position = PhysicalPosition::new(0, 0);
        let work_size = PhysicalSize::new(1920, 1080);

        let top_right = anchored_position(
            work_position,
            work_size,
            PhysicalPosition::new(1624, 16),
            PhysicalSize::new(280, 72),
            PhysicalSize::new(152, 56),
        );
        assert_eq!(top_right, PhysicalPosition::new(1752, 16));

        let bottom_left = anchored_position(
            work_position,
            work_size,
            PhysicalPosition::new(16, 984),
            PhysicalSize::new(240, 80),
            PhysicalSize::new(240, 240),
        );
        assert_eq!(bottom_left, PhysicalPosition::new(16, 824));
    }

    #[test]
    fn in_overlay_resize_keeps_the_top_edge_and_clamps_into_the_work_area() {
        let work_position = PhysicalPosition::new(0, 0);
        let work_size = PhysicalSize::new(1920, 1080);

        // Near the bottom the nearest-edge rule would move the header; top anchoring
        // keeps it while there is room.
        let grown = top_anchored_position(
            work_position,
            work_size,
            PhysicalPosition::new(1544, 700),
            PhysicalSize::new(360, 200),
            PhysicalSize::new(360, 340),
        );
        assert_eq!(grown, PhysicalPosition::new(1544, 700));

        // Without room, it moves up only as far as needed.
        let clamped = top_anchored_position(
            work_position,
            work_size,
            PhysicalPosition::new(1544, 900),
            PhysicalSize::new(360, 160),
            PhysicalSize::new(360, 300),
        );
        assert_eq!(clamped, PhysicalPosition::new(1544, 780));

        let shrunk = top_anchored_position(
            work_position,
            work_size,
            PhysicalPosition::new(16, 900),
            PhysicalSize::new(360, 180),
            PhysicalSize::new(360, 96),
        );
        assert_eq!(shrunk, PhysicalPosition::new(16, 900));
    }

    #[test]
    fn resize_clamps_an_oversized_window_to_the_work_area_origin() {
        let position = anchored_position(
            PhysicalPosition::new(-1920, 0),
            PhysicalSize::new(1280, 720),
            PhysicalPosition::new(-700, 680),
            PhysicalSize::new(152, 56),
            PhysicalSize::new(1400, 800),
        );

        assert_eq!(position, PhysicalPosition::new(-1920, 0));
    }

    #[test]
    fn minimized_overlay_is_revealed_instead_of_hidden() {
        assert!(!should_hide_main_window(true, true));
        assert!(!should_hide_main_window(false, false));
        assert!(should_hide_main_window(true, false));
    }

    #[test]
    fn minimized_overlay_position_is_not_persisted() {
        assert!(!should_persist_window_position(true));
        assert!(should_persist_window_position(false));
    }

    #[test]
    fn settings_window_opens_on_the_roomier_side_of_the_overlay() {
        let work_position = PhysicalPosition::new(0, 0);
        let work_size = PhysicalSize::new(1920, 1040);
        let window = PhysicalSize::new(520, 660);
        // Overlay hugging the right edge: open to its left.
        let left = settings_window_position_beside_overlay(
            Some((PhysicalPosition::new(1544, 16), PhysicalSize::new(360, 200))),
            work_position,
            work_size,
            window,
            12,
        );
        assert_eq!(left, PhysicalPosition::new(1544 - 12 - 520, 16));
        // Overlay near the left edge: open to its right.
        let right = settings_window_position_beside_overlay(
            Some((PhysicalPosition::new(20, 100), PhysicalSize::new(300, 72))),
            work_position,
            work_size,
            window,
            12,
        );
        assert_eq!(right, PhysicalPosition::new(20 + 300 + 12, 100));
    }

    #[test]
    fn settings_window_stays_inside_the_work_area_vertically_and_horizontally() {
        let work_position = PhysicalPosition::new(-1920, 40);
        let work_size = PhysicalSize::new(1920, 1000);
        let window = PhysicalSize::new(520, 660);
        // Overlay near the bottom: top-aligned would overflow, so clamp up.
        let bottom = settings_window_position_beside_overlay(
            Some((
                PhysicalPosition::new(-400, 900),
                PhysicalSize::new(360, 120),
            )),
            work_position,
            work_size,
            window,
            12,
        );
        assert_eq!(
            bottom,
            PhysicalPosition::new(-400 - 12 - 520, 40 + 1000 - 660)
        );
        // Overlay above the work area top: clamp down to the top.
        let top = settings_window_position_beside_overlay(
            Some((PhysicalPosition::new(-1900, 0), PhysicalSize::new(98, 56))),
            work_position,
            work_size,
            window,
            12,
        );
        assert_eq!(top, PhysicalPosition::new(-1900 + 98 + 12, 40));
        // A huge overlay leaves no room on either side: clamp to the work area.
        let squeezed = settings_window_position_beside_overlay(
            Some((
                PhysicalPosition::new(-1910, 50),
                PhysicalSize::new(1900, 400),
            )),
            work_position,
            work_size,
            window,
            12,
        );
        assert_eq!(squeezed, PhysicalPosition::new(-520, 50));
    }

    #[test]
    fn settings_window_is_centered_without_a_visible_overlay() {
        let centered = settings_window_position_beside_overlay(
            None,
            PhysicalPosition::new(0, 0),
            PhysicalSize::new(1920, 1040),
            PhysicalSize::new(520, 660),
            12,
        );
        assert_eq!(centered, PhysicalPosition::new(700, 190));
        // Taller than the work area: pinned to its origin.
        let oversized = settings_window_position_beside_overlay(
            None,
            PhysicalPosition::new(0, 0),
            PhysicalSize::new(1280, 600),
            PhysicalSize::new(520, 660),
            12,
        );
        assert_eq!(oversized, PhysicalPosition::new(380, 0));
    }

    #[test]
    fn settings_window_is_not_created_at_startup_in_tauri_config() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let settings = config["app"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|window| window["label"] == "settings")
            .unwrap();
        assert_eq!(settings["create"].as_bool(), Some(false));
        assert_eq!(settings["visible"].as_bool(), Some(false));
    }

    #[test]
    fn settings_lifecycle_coalesces_rapid_opens_and_keeps_latest_section() {
        let mut controller = SettingsWindowController::default();

        assert_eq!(
            controller.request_open(Some("weekly-plan".into()), false),
            SettingsOpenAction::Create { generation: 1 }
        );
        // Rapid second open while Creating must not create a second window.
        assert_eq!(
            controller.request_open(Some("services".into()), false),
            SettingsOpenAction::Noop
        );
        assert_eq!(
            controller.on_build_finished(1, true, false),
            SettingsBuildAction::WaitForReady
        );
        // Another open while AwaitingReady updates the pending deep-link section.
        assert_eq!(
            controller.request_open(Some("weekly-plan".into()), false),
            SettingsOpenAction::Noop
        );
        assert_eq!(
            controller.on_ready(false),
            SettingsReadyAction::ShowAndFocus
        );
        // React StrictMode double-invoke is idempotent.
        assert_eq!(controller.on_ready(false), SettingsReadyAction::None);
        assert_eq!(controller.take_section().as_deref(), Some("weekly-plan"));

        // Opening again while already Open focuses the existing window.
        assert_eq!(
            controller.request_open(Some("services".into()), false),
            SettingsOpenAction::FocusExisting {
                section: Some("services".into()),
            }
        );
    }

    #[test]
    fn settings_lifecycle_handles_ready_before_build_finished_race() {
        let mut controller = SettingsWindowController::default();
        assert_eq!(
            controller.request_open(None, false),
            SettingsOpenAction::Create { generation: 1 }
        );
        assert_eq!(
            controller.on_ready(false),
            SettingsReadyAction::ShowAndFocus
        );
        assert_eq!(
            controller.on_build_finished(1, true, false),
            SettingsBuildAction::None
        );
        assert_eq!(
            controller.phase,
            SettingsWindowPhase::Open { generation: 1 }
        );
    }

    #[test]
    fn settings_lifecycle_handles_close_during_creation_and_reopen_during_closing() {
        let mut controller = SettingsWindowController::default();
        assert_eq!(
            controller.request_open(Some("weekly-plan".into()), false),
            SettingsOpenAction::Create { generation: 1 }
        );
        // Closing while creating cancels the build and destroys as soon as it finishes.
        assert_eq!(controller.request_close(), SettingsCloseAction::None);
        assert_eq!(
            controller.on_build_finished(1, true, false),
            SettingsBuildAction::DestroyImmediately
        );
        // Re-opening while destroying queues a fresh creation after Destroyed fires.
        assert_eq!(
            controller.request_open(Some("services".into()), false),
            SettingsOpenAction::Noop
        );
        // Stale generation destroyed event is ignored.
        assert_eq!(
            controller.on_destroyed(99, false),
            SettingsDestroyedAction::None
        );
        assert_eq!(
            controller.on_destroyed(1, false),
            SettingsDestroyedAction::Create { generation: 2 }
        );
        assert_eq!(controller.take_section().as_deref(), Some("services"));

        // Native close while Open delegates to frontend; while Creating allows close.
        assert_eq!(
            controller.on_build_finished(2, true, false),
            SettingsBuildAction::WaitForReady
        );
        assert_eq!(
            controller.on_ready(false),
            SettingsReadyAction::ShowAndFocus
        );
        assert_eq!(
            controller.on_native_close_requested(2, false),
            SettingsNativeCloseAction::DelegateToFrontend
        );
        assert_eq!(
            controller.request_close(),
            SettingsCloseAction::HideAndDestroy { generation: 2 }
        );
        // Duplicate close request while Closing does not clear a queued reopen.
        assert_eq!(
            controller.request_open(Some("weekly-plan".into()), false),
            SettingsOpenAction::Noop
        );
        assert_eq!(controller.request_close(), SettingsCloseAction::None);
        assert_eq!(
            controller.on_destroyed(2, false),
            SettingsDestroyedAction::Create { generation: 3 }
        );
    }

    #[test]
    fn settings_session_generation_rejects_work_from_a_closed_window() {
        let mut controller = SettingsWindowController::default();
        assert_eq!(controller.session_generation(), None);

        controller.request_open(None, false);
        assert_eq!(controller.session_generation(), Some(1));
        controller.on_build_finished(1, true, false);
        controller.on_ready(false);
        assert_eq!(controller.session_generation(), Some(1));

        controller.request_close();
        assert_eq!(controller.session_generation(), None);
        controller.request_open(None, false);
        controller.on_destroyed(1, false);
        assert_eq!(controller.session_generation(), Some(2));
    }

    #[test]
    fn settings_lifecycle_blocks_and_cancels_work_during_app_exit() {
        let mut controller = SettingsWindowController::default();
        assert_eq!(
            controller.request_open(None, true),
            SettingsOpenAction::Ignore
        );

        assert_eq!(
            controller.request_open(None, false),
            SettingsOpenAction::Create { generation: 1 }
        );
        controller.on_app_exit();
        assert_eq!(
            controller.on_build_finished(1, true, true),
            SettingsBuildAction::DestroyImmediately
        );
        assert_eq!(
            controller.on_destroyed(1, true),
            SettingsDestroyedAction::None
        );
        assert_eq!(controller.phase, SettingsWindowPhase::Closed);

        // Exiting while Open lets native close through without delegating to React.
        assert_eq!(
            controller.request_open(None, false),
            SettingsOpenAction::Create { generation: 2 }
        );
        assert_eq!(
            controller.on_build_finished(2, true, false),
            SettingsBuildAction::WaitForReady
        );
        assert_eq!(
            controller.on_ready(false),
            SettingsReadyAction::ShowAndFocus
        );
        assert_eq!(
            controller.on_native_close_requested(2, true),
            SettingsNativeCloseAction::AllowClose
        );
        assert_eq!(
            controller.on_destroyed(2, true),
            SettingsDestroyedAction::None
        );
        assert_eq!(controller.phase, SettingsWindowPhase::Closed);
    }

    #[test]
    fn appearance_preview_cancel_active_reverts_unsaved_previews_on_destroy() {
        let persisted = appearance(100);
        let mut controller = OverlayAppearancePreviewController::default();
        let (session, _) = controller.begin(persisted);
        controller.preview(session, 1, 55).unwrap();
        assert!(controller.preview_language(session, 1));

        let (reverted, had_language) = controller.cancel_active(persisted);
        assert_eq!(reverted.unwrap().phase, OverlayAppearancePhase::Reverted);
        assert!(had_language);
        assert_eq!(controller.cancel_active(persisted), (None, false));
    }

    #[cfg(windows)]
    #[test]
    fn windows_renderer_defaults_to_native_and_honors_webview_fallback() {
        assert_eq!(
            super::resolve_overlay_renderer_from_env(None),
            super::OverlayRendererKind::NativeWindows
        );
        assert_eq!(
            super::resolve_overlay_renderer_from_env(Some("")),
            super::OverlayRendererKind::NativeWindows
        );
        assert_eq!(
            super::resolve_overlay_renderer_from_env(Some("native")),
            super::OverlayRendererKind::NativeWindows
        );
        assert_eq!(
            super::resolve_overlay_renderer_from_env(Some("webview")),
            super::OverlayRendererKind::WebView
        );
        assert_eq!(
            super::resolve_overlay_renderer_from_env(Some("  WebView  ")),
            super::OverlayRendererKind::WebView
        );
    }
}
