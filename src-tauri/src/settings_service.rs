//! Shared settings operations for the WebView and native window.
use super::{
    emit_appearance_update, emit_language_update, enabled_providers_from_settings, lane_popover,
    settings, AppState, OverlayAppearance, OverlayAppearanceUpdate, OverlayMenus,
    ProviderDiscoveryInfo, SettingsSession,
};
use crate::provider::CliInfo;
use crate::settings::{validate_overlay_opacity, EditableSettings, Language};
use crate::statusline::StatusLineProfileView;
use crate::usage::{ConnectionState, ProviderId};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use tauri::{Emitter, Manager};
use tauri_plugin_autostart::ManagerExt;

use crate::native_overlay;

pub(super) fn clear_pace_history(state: &AppState) -> Result<(), String> {
    state.pace.clear_history(&state.usage.state())
}

pub(super) fn notification_permission(
    app: &tauri::AppHandle,
    request: bool,
) -> Result<bool, String> {
    use tauri::plugin::PermissionState;
    use tauri_plugin_notification::NotificationExt;

    let notification = app.notification();
    let current = notification
        .permission_state()
        .map_err(|error| error.to_string())?;
    if current == PermissionState::Granted || !request {
        return Ok(current == PermissionState::Granted);
    }
    notification
        .request_permission()
        .map(|state| state == PermissionState::Granted)
        .map_err(|error| error.to_string())
}

pub(super) fn inspect_provider_cli(
    provider: ProviderId,
    path: Option<String>,
    state: &AppState,
) -> Result<CliInfo, String> {
    let explicit = path
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    state.usage.inspect_cli(provider, explicit)
}

pub(super) fn get_claude_statusline_state(state: &AppState) -> Vec<StatusLineProfileView> {
    state.statusline.list_profiles()
}

pub(super) fn connect_claude_statusline(
    settings_path: String,
    state: &AppState,
) -> Result<Vec<StatusLineProfileView>, String> {
    let trimmed = settings_path.trim();
    if trimmed.is_empty() {
        return Err("대상 settings.json 경로가 비어 있습니다.".to_string());
    }
    let path = PathBuf::from(trimmed);
    state.statusline.connect_profile(&path)?;
    state.usage.statusline_changed();
    Ok(state.statusline.list_profiles())
}

pub(super) fn disconnect_claude_statusline(
    settings_path: String,
    state: &AppState,
) -> Result<Vec<StatusLineProfileView>, String> {
    let trimmed = settings_path.trim();
    if trimmed.is_empty() {
        return Err("대상 settings.json 경로가 비어 있습니다.".to_string());
    }
    let path = PathBuf::from(trimmed);
    state.statusline.disconnect_profile(&path)?;
    state.usage.statusline_changed();
    Ok(state.statusline.list_profiles())
}

pub(super) async fn begin_settings_session(
    app: &tauri::AppHandle,
    state: &AppState,
) -> Result<SettingsSession, String> {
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
    start_session(app, state, generation, provider_discovery)
}

const CLOSED: &str = "설정 창이 닫혔습니다.";

fn is_overlay_visible(app: &tauri::AppHandle) -> bool {
    if crate::is_native_overlay(app) {
        return app
            .try_state::<std::sync::Arc<native_overlay::NativeOverlayController>>()
            .and_then(|ctrl| ctrl.main_window_rect())
            .is_some();
    }
    app.get_webview_window("main")
        .and_then(|window| window.is_visible().ok())
        .unwrap_or(true)
}

fn current_weekly_resets(state: &AppState) -> Vec<(ProviderId, i64)> {
    let mut resets = Vec::new();
    for provider in state.usage.state().providers.iter().filter(|p| p.enabled) {
        for window in &provider.windows {
            if crate::overlay_model::is_weekly_window(window)
                && !crate::overlay_model::is_luna_reserve(window)
            {
                if let Some(at) = window.resets_at {
                    let item = (provider.provider, at);
                    if !resets.contains(&item) {
                        resets.push(item);
                    }
                }
            }
        }
    }
    resets
}

pub(super) fn start_session(
    app: &tauri::AppHandle,
    state: &AppState,
    generation: u64,
    provider_discovery: Vec<ProviderDiscoveryInfo>,
) -> Result<SettingsSession, String> {
    let settings = state.settings.editable_settings();
    let launch_at_login = launch_at_login_state(app)?;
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
        emit_appearance_update(app, update);
    }
    emit_language_update(app, settings.language);
    Ok(SettingsSession {
        session_id,
        settings,
        launch_at_login,
        provider_discovery,
        overlay_visible: is_overlay_visible(app),
        weekly_resets: current_weekly_resets(state),
    })
}

pub(super) fn preview_overlay_opacity(
    session_id: u64,
    revision: u64,
    overlay_opacity: u8,
    app: &tauri::AppHandle,
    state: &AppState,
) -> Result<Option<OverlayAppearanceUpdate>, String> {
    validate_overlay_opacity(overlay_opacity)?;
    let update = state
        .appearance_preview
        .lock()
        .map_err(|_| "오버레이 미리보기 상태를 잠글 수 없습니다.".to_string())?
        .preview(session_id, revision, overlay_opacity);
    if let Some(update) = update {
        emit_appearance_update(app, update);
    }
    Ok(update)
}

pub(super) fn preview_language(
    session_id: u64,
    revision: u64,
    language: Language,
    app: &tauri::AppHandle,
    state: &AppState,
) -> Result<bool, String> {
    let accepted = state
        .appearance_preview
        .lock()
        .map_err(|_| "오버레이 미리보기 상태를 잠글 수 없습니다.".to_string())?
        .preview_language(session_id, revision);
    if accepted {
        emit_language_update(app, language);
    }
    Ok(accepted)
}

pub(super) fn save_editable_settings(
    session_id: u64,
    settings: EditableSettings,
    launch_at_login: bool,
    app: &tauri::AppHandle,
    state: &AppState,
    menus: &OverlayMenus,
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

    let previous_launch_at_login = launch_at_login_state(app)?;
    let launch_at_login_changed =
        update_launch_at_login(app, previous_launch_at_login, launch_at_login)?;
    let applied_launch_at_login = match launch_at_login_state(app) {
        Ok(applied) if applied == launch_at_login => applied,
        Ok(applied) => {
            let rollback = launch_at_login_changed
                .then(|| update_launch_at_login(app, applied, previous_launch_at_login));
            return match rollback {
                Some(Err(rollback_error)) => Err(format!(
                    "자동 시작 상태가 요청한 값으로 적용되지 않았고 복원에도 실패했습니다: {rollback_error}"
                )),
                _ => Err("자동 시작 상태가 요청한 값으로 적용되지 않았습니다.".to_string()),
            };
        }
        Err(read_error) => {
            let rollback = launch_at_login_changed
                .then(|| update_launch_at_login(app, launch_at_login, previous_launch_at_login));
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
                    update_launch_at_login(app, launch_at_login, previous_launch_at_login)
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
    emit_appearance_update(app, update);
    if previous_language != saved.language {
        menus
            .sync_language(saved.language)
            .map_err(|error| error.to_string())?;
    }
    if providers_changed {
        let enabled = enabled_providers_from_settings(&state.settings);
        let saved_display = state.settings.display_providers();
        let _ = menus.sync_providers(&enabled, &saved_display);
        lane_popover::close(app, true);
        native_overlay::notify_display_providers_changed(app, saved_display.clone());
        let _ = app.emit("ui://display-providers-changed", saved_display);
    }
    native_overlay::notify_settings_saved(app, &state.settings);
    emit_language_update(app, saved.language);
    let provider_discovery = collect_provider_discovery(state);
    Ok(SettingsSession {
        session_id: next_session_id,
        settings: saved,
        launch_at_login: applied_launch_at_login,
        provider_discovery,
        overlay_visible: is_overlay_visible(app),
        weekly_resets: current_weekly_resets(state),
    })
}

pub(super) fn cancel_settings_session(
    session_id: u64,
    app: &tauri::AppHandle,
    state: &AppState,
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
        emit_appearance_update(app, update);
    }
    emit_language_update(app, persisted_language);
    Ok(())
}

pub(super) fn collect_provider_discovery(state: &AppState) -> Vec<ProviderDiscoveryInfo> {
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

fn launch_at_login_state(app: &tauri::AppHandle) -> Result<bool, String> {
    app.autolaunch()
        .is_enabled()
        .map_err(|error| format!("자동 시작 상태를 확인할 수 없습니다: {error}"))
}

pub(super) fn apply_launch_at_login_change<Enable, Disable>(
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
