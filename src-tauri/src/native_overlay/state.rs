//! Platform-independent overlay render state, transition target synchronization,
//! and shared helper utilities for native overlay controllers (Windows & Linux).

#![cfg(any(windows, target_os = "linux"))]
#![allow(dead_code)]

use crate::native_overlay::layout::{ControlId, OverlayHitMap};
use crate::native_overlay::painter::PaintInteraction;
use crate::native_overlay::transitions::{
    TransitionKey, TransitionTracker, DURATION_CHEVRON_MS, DURATION_CONTROL_MS,
};
use crate::overlay_model::ProviderUiContext;
use crate::pace::PaceViewState;
use crate::settings::{effective_display_providers, Language, OverlaySize, SettingsStore};
use crate::usage::{ProviderId, UsageViewState};
use std::collections::HashMap;
use std::time::Instant;
use tauri::Window;

pub(crate) struct OverlayRenderState {
    pub(crate) usage: UsageViewState,
    pub(crate) pace: PaceViewState,
    pub(crate) size: OverlaySize,
    pub(crate) saved_display_providers: Vec<ProviderId>,
    pub(crate) language: Language,
    pub(crate) opacity_pct: u8,
    pub(crate) last_appearance_update_id: u64,
    pub(crate) logical_width: f64,
    pub(crate) logical_height: f64,
    pub(crate) scale: f64,
    pub(crate) ui_ctx: HashMap<ProviderId, ProviderUiContext>,
    pub(crate) interaction: PaintInteraction,
    pub(crate) hit_map: OverlayHitMap,
    pub(crate) transitions: TransitionTracker,
}

impl OverlayRenderState {
    pub(crate) fn sync_transition_targets(&mut self, now: Instant) {
        let more_visible = self.interaction.card_hovered
            || self.interaction.focused_control.as_ref() == Some(&ControlId::MoreMenu)
            || self.interaction.hovered_control.as_ref() == Some(&ControlId::MoreMenu);
        let more_hovered = self.interaction.hovered_control.as_ref() == Some(&ControlId::MoreMenu);
        let more_pressed = self.interaction.pressed_control.as_ref() == Some(&ControlId::MoreMenu);

        self.transitions.set_target(
            TransitionKey::MoreMenuOpacity,
            if more_visible { 1.0 } else { 0.0 },
            DURATION_CONTROL_MS,
            now,
        );
        self.transitions.set_target(
            TransitionKey::MoreMenuHover,
            if more_hovered { 1.0 } else { 0.0 },
            DURATION_CONTROL_MS,
            now,
        );
        self.transitions.set_target(
            TransitionKey::MoreMenuPress,
            if more_pressed { 1.0 } else { 0.0 },
            DURATION_CONTROL_MS,
            now,
        );

        if self.size == OverlaySize::Large {
            let enabled = &self.usage.layout.enabled_providers;
            if self.usage.layout.large.show_provider_chips {
                let visible = effective_display_providers(&self.saved_display_providers, enabled);
                for &provider in enabled {
                    let active = visible.contains(&provider);
                    let locked = active && visible.len() == 1;
                    let hovered = self.interaction.hovered_control.as_ref()
                        == Some(&ControlId::ProviderChip(provider));
                    self.transitions.set_target(
                        TransitionKey::ChipActive(provider),
                        if active { 1.0 } else { 0.0 },
                        DURATION_CONTROL_MS,
                        now,
                    );
                    self.transitions.set_target(
                        TransitionKey::ChipHover(provider),
                        if hovered && !locked { 1.0 } else { 0.0 },
                        DURATION_CONTROL_MS,
                        now,
                    );
                }
            }

            let mut seen_peek_ids: Vec<String> = self
                .hit_map
                .controls
                .iter()
                .filter_map(|c| match &c.id {
                    ControlId::PeekToggle(wid) => Some(wid.clone()),
                    _ => None,
                })
                .collect();
            if let Some(ref open_id) = self.interaction.peek_window_id {
                if !seen_peek_ids.iter().any(|w| w == open_id) {
                    seen_peek_ids.push(open_id.clone());
                }
            }
            for wid in seen_peek_ids {
                let expanded = self.interaction.peek_window_id.as_deref() == Some(wid.as_str());
                let hovered = self.interaction.hovered_control.as_ref()
                    == Some(&ControlId::PeekToggle(wid.clone()));
                self.transitions.set_target(
                    TransitionKey::PeekHighlight(wid.clone()),
                    if expanded || hovered { 1.0 } else { 0.0 },
                    DURATION_CONTROL_MS,
                    now,
                );
                self.transitions.set_target(
                    TransitionKey::PeekRotation(wid),
                    if expanded { 1.0 } else { 0.0 },
                    DURATION_CHEVRON_MS,
                    now,
                );
            }
        }
    }
}

pub(crate) fn provider_display_name(provider: ProviderId) -> &'static str {
    provider.display_name()
}

pub(crate) fn cli_action_error_message(
    provider: ProviderId,
    error: &str,
    language: Language,
) -> String {
    if language == Language::Ko && !error.is_empty() {
        return error.to_string();
    }
    let name = provider_display_name(provider);
    match language {
        Language::Ko => format!("{name} CLI 설정을 변경하지 못했습니다."),
        Language::En => format!("Couldn't change the {name} CLI setting."),
    }
}

pub(crate) fn initial_ui_ctx(settings: &SettingsStore) -> HashMap<ProviderId, ProviderUiContext> {
    let mut map = HashMap::new();
    for provider in ProviderId::REGISTERED {
        let configured_cli_path = settings
            .provider_executable(provider)
            .map(|p| p.to_string_lossy().into_owned());
        map.insert(
            provider,
            ProviderUiContext {
                configured_cli_path,
                ..Default::default()
            },
        );
    }
    map
}

pub(crate) fn opacity_to_alpha(opacity_pct: u8) -> u8 {
    let pct = f64::from(opacity_pct.clamp(10, 100));
    ((pct / 100.0) * 255.0).round().clamp(25.0, 255.0) as u8
}

pub(crate) fn compute_initial_position(
    window: &Window,
    settings: &SettingsStore,
    phys_w: i32,
    phys_h: i32,
) -> (i32, i32) {
    let Ok(monitors) = window.available_monitors() else {
        return (120, 120);
    };
    if let Some(stored) = settings.window_position() {
        if let Some(monitor) = monitors.iter().find(|monitor| {
            let pos = monitor.work_area().position;
            let size = monitor.work_area().size;
            stored.x >= pos.x
                && stored.y >= pos.y
                && stored.x < pos.x + size.width as i32
                && stored.y < pos.y + size.height as i32
        }) {
            let pos = monitor.work_area().position;
            let size = monitor.work_area().size;
            let max_x = pos.x + size.width as i32 - phys_w;
            let max_y = pos.y + size.height as i32 - phys_h;
            let x = stored.x.clamp(pos.x, max_x.max(pos.x));
            let y = stored.y.clamp(pos.y, max_y.max(pos.y));
            return (x, y);
        }
    }
    if let Ok(Some(monitor)) = window.primary_monitor() {
        let scale = monitor.scale_factor();
        let margin = (16.0 * scale).round() as i32;
        let pos = monitor.work_area().position;
        let size = monitor.work_area().size;
        let x = pos.x + size.width as i32 - phys_w - margin;
        let y = pos.y + margin;
        return (x, y);
    }
    (120, 120)
}
