//! Windows native overlay controller (`tauri::Window` without WebView2).
//!
//! Owns the webview-less main overlay window, its Win32 `LayeredPresenter`, `OverlayPainter`,
//! `OverlayHitMap`, `NativeTooltip`, `NativeLanePopover`, and `WindowA11y`. All Win32 and Tauri
//! window calls execute on the main UI thread and never hold locks across synchronous Win32 calls.

#![cfg(windows)]

pub mod a11y;
pub mod layout;
pub mod painter;
pub mod popover;
pub mod tooltip;
pub mod transitions;
pub mod win_layered;

use crate::lane_popover::{LaneAnchor, PopoverSide};
use crate::overlay_model::{
    build_lane_drawer, build_large_overlay, build_middle_overlay, build_small_overlay,
    ClockContext, ProviderUiContext,
};
use crate::pace::PaceViewState;
use crate::settings::{
    effective_display_providers, Language, OverlaySize, SettingsStore, StoredPosition,
};
use crate::usage::{ProviderId, UsageViewState};
use crate::{
    anchored_position, overlay_dimensions, should_hide_main_window, should_persist_window_position,
    top_anchored_position, AppState, OverlayAppearanceUpdate, OverlayMenus,
};
use a11y::{build_large_a11y_tree, build_middle_a11y_tree, build_small_a11y_tree, WindowA11y};
use accesskit::Action;
use layout::{ControlId, LogicalRect, OverlayHitMap};
use painter::{OverlayPainter, PaintInteraction};
use popover::NativeLanePopover;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{
    AppHandle, LogicalPosition, Manager, Monitor, PhysicalPosition, PhysicalSize, Window,
    WindowEvent,
};
use tooltip::{position_tooltip, reveal_tooltip_window, NativeTooltip};
use transitions::{TransitionKey, TransitionTracker, DURATION_CHEVRON_MS, DURATION_CONTROL_MS};
use win_layered::{
    configure_layered_styles, extract_hwnd, get_window_rect, install_input_subclass,
    pick_file_dialog, set_window_pos_rect, CursorKind, KeyEvent, LayeredPresenter,
    WindowInputEvent, HIDE_FROM_ALT_TAB, MAIN_SUBCLASS_UID,
};

struct OverlayRenderState {
    usage: UsageViewState,
    pace: PaceViewState,
    size: OverlaySize,
    saved_display_providers: Vec<ProviderId>,
    language: Language,
    opacity_pct: u8,
    last_appearance_update_id: u64,
    logical_width: f64,
    logical_height: f64,
    scale: f64,
    ui_ctx: HashMap<ProviderId, ProviderUiContext>,
    interaction: PaintInteraction,
    hit_map: OverlayHitMap,
    transitions: TransitionTracker,
}

impl OverlayRenderState {
    fn sync_transition_targets(&mut self, now: Instant) {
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

pub struct NativeOverlayController {
    app: AppHandle,
    window: Window,
    hwnd: isize,
    state: Mutex<OverlayRenderState>,
    painter: Mutex<OverlayPainter>,
    presenter: Mutex<LayeredPresenter>,
    tooltip: Mutex<NativeTooltip>,
    popover: NativeLanePopover,
    a11y: Mutex<Option<WindowA11y>>,
    animating: Arc<AtomicBool>,
}

impl NativeOverlayController {
    pub fn init(
        app: &AppHandle,
        settings: &SettingsStore,
        initial_usage: UsageViewState,
        initial_pace: PaceViewState,
    ) -> Result<Arc<Self>, String> {
        let size = settings.overlay_size();
        let opacity_pct = settings.overlay_appearance().overlay_opacity;
        let language = settings.language();
        let saved_display_providers = settings.display_providers();
        let ui_ctx = initial_ui_ctx(settings);

        // Build webview-less Tauri Window (`visible(false)` is required before AccessKit attaches).
        let window = Window::builder(app, "main")
            .title("QuotaPacer")
            .inner_size(300.0, 72.0)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .minimizable(false)
            .resizable(false)
            .shadow(false)
            .visible(false)
            .build()
            .map_err(|e| format!("failed to build native overlay window: {e}"))?;

        let hwnd = extract_hwnd(&window)?;
        let scale = window.scale_factor().unwrap_or(1.0);

        let max_work_area_height = window
            .current_monitor()
            .ok()
            .flatten()
            .map(|m| m.work_area().size.height as f64 / m.scale_factor());
        let (logical_width, logical_height) =
            overlay_dimensions(size, &initial_usage.layout, max_work_area_height);

        let phys_w = (logical_width * scale).round().max(1.0) as i32;
        let phys_h = (logical_height * scale).round().max(1.0) as i32;

        // Attach AccessKit BEFORE showing the window (required by accesskit_windows).
        let app_for_a11y = app.clone();
        let a11y_adapter = WindowA11y::attach(
            hwnd,
            "QuotaPacer",
            f64::from(phys_w),
            f64::from(phys_h),
            Arc::new(move |action, ctrl_id| {
                let app_inner = app_for_a11y.clone();
                let _ = app_for_a11y.run_on_main_thread(move || {
                    if let Some(ctrl) = app_inner.try_state::<Arc<NativeOverlayController>>() {
                        ctrl.handle_a11y_action(&app_inner, action, ctrl_id);
                    }
                });
            }),
        );

        let resource_dir = app.path().resource_dir().ok();
        let painter = OverlayPainter::new(resource_dir.as_deref());
        let presenter = LayeredPresenter::new(hwnd);

        let controller = Arc::new(Self {
            app: app.clone(),
            window: window.clone(),
            hwnd,
            state: Mutex::new(OverlayRenderState {
                usage: initial_usage,
                pace: initial_pace,
                size,
                saved_display_providers,
                language,
                opacity_pct,
                last_appearance_update_id: 0,
                logical_width,
                logical_height,
                scale,
                ui_ctx,
                interaction: PaintInteraction::default(),
                hit_map: OverlayHitMap::default(),
                transitions: TransitionTracker::new(),
            }),
            painter: Mutex::new(painter),
            presenter: Mutex::new(presenter),
            tooltip: Mutex::new(NativeTooltip::new()),
            popover: NativeLanePopover::new(),
            a11y: Mutex::new(Some(a11y_adapter)),
            animating: Arc::new(AtomicBool::new(false)),
        });

        // Position and size before show.
        let (target_x, target_y) = compute_initial_position(&window, settings, phys_w, phys_h);
        set_window_pos_rect(hwnd, target_x, target_y, phys_w, phys_h);

        // Install Tauri window lifecycle handler (CloseRequested -> hide).
        let app_for_ev = app.clone();
        let win_for_ev = window.clone();
        let ctrl_for_ev = Arc::clone(&controller);
        window.on_window_event(move |event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                let should_exit = app_for_ev
                    .try_state::<AppState>()
                    .map(|s| s.exiting.load(Ordering::SeqCst))
                    .unwrap_or(false);
                if !should_exit {
                    api.prevent_close();
                    ctrl_for_ev.hide_tooltip();
                    ctrl_for_ev.close_popover(true);
                    let _ = win_for_ev.hide();
                }
            }
            WindowEvent::Moved(pos) => {
                if !should_persist_window_position(win_for_ev.is_minimized().unwrap_or(false)) {
                    return;
                }
                if let Some(state) = app_for_ev.try_state::<AppState>() {
                    let _ = state
                        .settings
                        .set_window_position(StoredPosition { x: pos.x, y: pos.y });
                }
            }
            WindowEvent::Focused(focused) => {
                if !focused {
                    ctrl_for_ev.hide_tooltip();
                }
                ctrl_for_ev.on_popover_focus_changed(&app_for_ev, PopoverSide::Main, *focused);
            }
            _ => {}
        });

        // Install Win32 input / DPI subclass.
        let app_for_input = app.clone();
        let ctrl_for_input = Arc::clone(&controller);
        install_input_subclass(
            hwnd,
            MAIN_SUBCLASS_UID,
            Box::new(move |ev| ctrl_for_input.handle_input_event(&app_for_input, ev)),
        )
        .map_err(|e| e.to_string())?;

        // Show window, then IMMEDIATELY reapply WS_EX_LAYERED (tao::Window::show overwrites GWL_EXSTYLE).
        let _ = window.show();
        configure_layered_styles(hwnd, HIDE_FROM_ALT_TAB, false);

        // First paint & present.
        controller.redraw();
        Ok(controller)
    }

    pub fn main_window_rect(
        &self,
    ) -> Option<(PhysicalPosition<i32>, PhysicalSize<u32>, Option<Monitor>)> {
        if !self.window.is_visible().unwrap_or(false) || self.window.is_minimized().unwrap_or(false)
        {
            return None;
        }
        let (x, y, w, h) = get_window_rect(self.hwnd);
        if w <= 0 || h <= 0 {
            return None;
        }
        let monitor = self.window.current_monitor().ok().flatten();
        Some((
            PhysicalPosition::new(x, y),
            PhysicalSize::new(w as u32, h as u32),
            monitor,
        ))
    }

    pub fn redraw(&self) {
        let still_active = self.render_frame(true);
        if still_active {
            self.ensure_animation_loop();
        }
    }

    fn render_frame(&self, sync_targets: bool) -> bool {
        let now = Instant::now();
        let (
            size,
            usage,
            pace,
            saved_display_providers,
            language,
            ui_ctx,
            interaction,
            logical_height,
            scale,
            opacity_pct,
        ) = {
            let mut guard = self.state.lock().unwrap();
            if sync_targets {
                guard.sync_transition_targets(now);
            }
            let (vals, _) = guard.transitions.sample_and_prune(now);
            guard.interaction.transitions = vals;
            (
                guard.size,
                guard.usage.clone(),
                guard.pace.clone(),
                guard.saved_display_providers.clone(),
                guard.language,
                guard.ui_ctx.clone(),
                guard.interaction.clone(),
                guard.logical_height,
                guard.scale,
                guard.opacity_pct,
            )
        };

        let clock = ClockContext::local_now();
        let mut hit_map = OverlayHitMap::default();
        let group_alpha = opacity_to_alpha(opacity_pct);
        let scale_f32 = scale as f32;

        let mut painter = self.painter.lock().unwrap();
        let (pixmap, a11y_snap) = match size {
            OverlaySize::Small => {
                let model = build_small_overlay(&usage, &pace, &ui_ctx, clock, language);
                let pm = painter.render_small(&model, &interaction, scale_f32, &mut hit_map);
                let snap = build_small_a11y_tree(
                    &model,
                    &hit_map,
                    interaction.focused_control.as_ref(),
                    scale,
                );
                (pm, snap)
            }
            OverlaySize::Middle => {
                let model = build_middle_overlay(&usage, &pace, &ui_ctx, clock, language);
                let pm = painter.render_middle(&model, &interaction, scale_f32, &mut hit_map);
                let snap = build_middle_a11y_tree(
                    &model,
                    &hit_map,
                    interaction.focused_control.as_ref(),
                    scale,
                );
                (pm, snap)
            }
            OverlaySize::Large => {
                let model = build_large_overlay(
                    &usage,
                    &pace,
                    &saved_display_providers,
                    &ui_ctx,
                    clock,
                    language,
                );
                let pm = painter.render_large(
                    &model,
                    logical_height,
                    &interaction,
                    scale_f32,
                    &mut hit_map,
                );
                let snap = build_large_a11y_tree(
                    &model,
                    logical_height,
                    &hit_map,
                    interaction.focused_control.as_ref(),
                    interaction.peek_window_id.as_deref(),
                    scale,
                );
                (pm, snap)
            }
        };
        let _ = self.presenter.lock().unwrap().present(pixmap, group_alpha);
        drop(painter);

        if let Ok(mut a11y_guard) = self.a11y.lock() {
            if let Some(ref mut adapter) = *a11y_guard {
                adapter.update(a11y_snap);
            }
        }

        let clamped_scroll = interaction.scroll_y.clamp(0.0, hit_map.max_scroll_y);
        let mut transitions_active = false;
        if let Ok(mut guard) = self.state.lock() {
            guard.interaction.scroll_y = clamped_scroll;
            guard.hit_map = hit_map;
            // Seed newly discovered controls (e.g. PeekToggle lanes on initial render) so their
            // very first hover or click animates smoothly from their settled baseline.
            guard.sync_transition_targets(now);
            transitions_active = guard.transitions.is_active();
        }
        transitions_active
    }

    fn tick_transitions(&self) -> bool {
        if !self.window.is_visible().unwrap_or(false) {
            if let Ok(mut guard) = self.state.lock() {
                guard.transitions.reset();
                self.animating.store(false, Ordering::SeqCst);
            }
            return false;
        }
        let still_active = self.render_frame(false);
        if !still_active {
            // Re-check under the state lock before clearing `animating` so a concurrent event
            // that just queued a fresh transition cannot miss spawning a worker thread.
            if let Ok(guard) = self.state.lock() {
                if guard.transitions.is_active() {
                    return true;
                }
                self.animating.store(false, Ordering::SeqCst);
            } else {
                self.animating.store(false, Ordering::SeqCst);
            }
        }
        still_active
    }

    fn ensure_animation_loop(&self) {
        if self
            .animating
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let app_clone = self.app.clone();
        let flag = Arc::clone(&self.animating);
        let spawned = std::thread::Builder::new()
            .name("native-overlay-anim".to_string())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_millis(16));
                let (tx, rx) = mpsc::sync_channel::<bool>(1);
                let app_for_main = app_clone.clone();
                let dispatched = app_clone.run_on_main_thread(move || {
                    let cont = app_for_main
                        .try_state::<Arc<NativeOverlayController>>()
                        .map(|ctrl| ctrl.tick_transitions())
                        .unwrap_or(false);
                    let _ = tx.send(cont);
                });
                if dispatched.is_err() {
                    flag.store(false, Ordering::SeqCst);
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(true) => continue,
                    Ok(false) => break,
                    Err(_) => {
                        flag.store(false, Ordering::SeqCst);
                        break;
                    }
                }
            });
        if spawned.is_err() {
            self.animating.store(false, Ordering::SeqCst);
        }
    }

    pub fn on_appearance_update(&self, update: OverlayAppearanceUpdate) {
        let accepted = {
            let mut guard = self.state.lock().unwrap();
            if update.update_id <= guard.last_appearance_update_id {
                false
            } else {
                guard.last_appearance_update_id = update.update_id;
                guard.opacity_pct = update.appearance.overlay_opacity;
                true
            }
        };
        if accepted {
            let alpha = opacity_to_alpha(update.appearance.overlay_opacity);
            let _ = self
                .presenter
                .lock()
                .unwrap()
                .present_cached_with_alpha(alpha);
        }
    }

    pub fn on_usage_changed(&self, app: &AppHandle, usage: UsageViewState) {
        let anchor_top = app
            .try_state::<AppState>()
            .map(|s| s.top_anchor_active())
            .unwrap_or(false);
        let (size, layout_changed) = {
            let mut guard = self.state.lock().unwrap();
            if usage.revision <= guard.usage.revision {
                return;
            }
            let old_layout = guard.usage.layout.clone();
            guard.usage = usage;
            let changed = guard.usage.layout != old_layout;
            (guard.size, changed)
        };
        if layout_changed {
            self.hide_tooltip();
            self.resize_for_layout(size, anchor_top);
        }
        self.redraw();
        if self.popover.open_window_id().is_some() {
            self.sync_popover(app);
        }
    }

    pub fn on_pace_changed(&self, app: &AppHandle, pace: PaceViewState) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.pace == pace {
                return;
            }
            guard.pace = pace;
        }
        self.redraw();
        if self.popover.open_window_id().is_some() {
            self.sync_popover(app);
        }
    }

    pub fn on_size_changed(&self, size: OverlaySize) {
        self.hide_tooltip();
        self.close_popover(true);
        if let Ok(mut guard) = self.state.lock() {
            guard.size = size;
            guard.interaction.scroll_y = 0.0;
            guard.interaction.focused_control = None;
            guard.interaction.hovered_control = None;
            guard.interaction.pressed_control = None;
            guard.interaction.peek_window_id = None;
            guard.transitions.reset();
        }
        self.resize_for_layout(size, false);
        self.redraw();
    }

    pub fn on_display_providers_changed(&self, saved: Vec<ProviderId>) {
        self.hide_tooltip();
        self.close_popover(true);
        if let Ok(mut guard) = self.state.lock() {
            guard.saved_display_providers = saved;
            guard.interaction.peek_window_id = None;
        }
        self.redraw();
    }

    pub fn on_language_changed(&self, app: &AppHandle, language: Language) {
        self.hide_tooltip();
        if let Ok(mut guard) = self.state.lock() {
            guard.language = language;
        }
        self.redraw();
        if self.popover.open_window_id().is_some() {
            self.sync_popover(app);
        }
    }

    pub fn on_settings_saved(&self, settings: &SettingsStore) {
        if let Ok(mut guard) = self.state.lock() {
            for provider in ProviderId::REGISTERED {
                let next_path = settings
                    .provider_executable(provider)
                    .map(|p| p.to_string_lossy().into_owned());
                let entry = guard.ui_ctx.entry(provider).or_default();
                if entry.configured_cli_path != next_path {
                    entry.configured_cli_path = next_path;
                    entry.cli_error = None;
                }
                entry.consent_error = None;
            }
        }
        self.redraw();
    }

    pub fn show_and_reveal(&self, settings: &SettingsStore) {
        let _ = self.window.show();
        let _ = self.window.unminimize();
        configure_layered_styles(self.hwnd, HIDE_FROM_ALT_TAB, false);
        let (_, _, w, h) = get_window_rect(self.hwnd);
        if w > 0 && h > 0 {
            let (x, y) = compute_initial_position(&self.window, settings, w, h);
            set_window_pos_rect(self.hwnd, x, y, w, h);
        }
        let _ = self.window.set_focus();
        self.redraw();
    }

    pub fn hide(&self) {
        self.hide_tooltip();
        self.close_popover(true);
        if let Ok(mut guard) = self.state.lock() {
            guard.transitions.reset();
        }
        let _ = self.window.hide();
    }

    pub fn toggle_visibility(&self, settings: &SettingsStore) {
        let is_visible = self.window.is_visible().unwrap_or(false);
        let is_minimized = self.window.is_minimized().unwrap_or(false);
        if should_hide_main_window(is_visible, is_minimized) {
            self.hide();
        } else {
            self.show_and_reveal(settings);
        }
    }

    pub fn close_popover(&self, clear_peek: bool) {
        let was_open = self.popover.close();
        if clear_peek {
            let cleared = self
                .state
                .lock()
                .ok()
                .and_then(|mut g| g.interaction.peek_window_id.take())
                .is_some();
            if was_open || cleared {
                self.redraw();
            }
        }
    }

    pub fn on_popover_focus_changed(&self, app: &AppHandle, side: PopoverSide, focused: bool) {
        self.popover.on_focus_changed(app, side, focused);
    }

    pub fn dismiss_popover_if_unfocused(&self, generation: u64) {
        if self.popover.should_dismiss(generation) {
            self.close_popover(true);
        }
    }

    pub fn handle_popover_input(&self, app: &AppHandle, event: WindowInputEvent) -> CursorKind {
        let (cursor, should_close) = self.popover.handle_input(app, event, &self.painter);
        if should_close {
            self.close_popover(true);
        }
        cursor
    }

    pub fn handle_popover_a11y_action(&self, app: &AppHandle, action: Action, id: ControlId) {
        let should_close = self
            .popover
            .handle_a11y_action(app, action, id, &self.painter);
        if should_close {
            self.close_popover(true);
        }
    }

    fn sync_popover(&self, app: &AppHandle) {
        if !self.window.is_visible().unwrap_or(false) {
            self.close_popover(true);
            return;
        }
        let (peek_id, size, usage, pace, language, scale, logical_h, anchor_opt) = {
            let guard = self.state.lock().unwrap();
            let peek = guard.interaction.peek_window_id.clone();
            let anchor = peek
                .as_ref()
                .and_then(|wid| guard.hit_map.lane_anchors.get(wid).copied());
            (
                peek,
                guard.size,
                guard.usage.clone(),
                guard.pace.clone(),
                guard.language,
                guard.scale,
                guard.logical_height,
                anchor,
            )
        };

        let (Some(window_id), OverlaySize::Large) = (peek_id, size) else {
            self.popover.close();
            return;
        };

        let Some((top, bottom)) = anchor_opt else {
            self.close_popover(true);
            return;
        };
        if bottom <= 42.0 || top >= logical_h - 2.0 {
            self.close_popover(true);
            return;
        }

        let clock = ClockContext::local_now();
        let Some(drawer) = build_lane_drawer(&usage, &pace, &window_id, clock, language) else {
            self.close_popover(true);
            return;
        };

        let (ox, oy, _, _) = get_window_rect(self.hwnd);
        let Some(monitor) = self.window.current_monitor().ok().flatten() else {
            return;
        };
        let work = monitor.work_area();
        let _ = self.popover.show_or_update(
            app,
            self.hwnd,
            PhysicalPosition::new(ox, oy),
            scale,
            LaneAnchor { top, bottom },
            work.position,
            work.size,
            drawer,
            &self.painter,
        );
    }

    fn handle_a11y_action(&self, app: &AppHandle, action: Action, id: ControlId) {
        match action {
            Action::Focus => {
                let changed = {
                    let mut guard = self.state.lock().unwrap();
                    let c = guard.interaction.focused_control.as_ref() != Some(&id);
                    guard.interaction.focused_control = Some(id);
                    c
                };
                if changed {
                    self.redraw();
                }
            }
            Action::Click | Action::Expand | Action::Collapse => {
                let target = {
                    let guard = self.state.lock().unwrap();
                    guard
                        .hit_map
                        .controls
                        .iter()
                        .find(|c| c.id == id && c.enabled)
                        .map(|c| c.rect)
                };
                if let Some(rect) = target {
                    match (action, id) {
                        (Action::Click, id) => self.activate_control(app, id, Some(rect)),
                        (Action::Expand, ControlId::PeekToggle(window_id)) => {
                            self.set_peek_open(app, window_id, Some(true));
                        }
                        (Action::Collapse, ControlId::PeekToggle(window_id)) => {
                            self.set_peek_open(app, window_id, Some(false));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn hide_tooltip(&self) {
        let win = self
            .tooltip
            .lock()
            .ok()
            .and_then(|mut t| t.cancel_and_take_hide());
        if let Some(w) = win {
            let _ = w.hide();
        }
    }

    fn schedule_tooltip(
        &self,
        app: &AppHandle,
        key: String,
        target_rect: LogicalRect,
        text: String,
    ) {
        let scheduled = {
            let mut tip = self.tooltip.lock().unwrap();
            let gen_counter = tip.generation_counter();
            tip.schedule(key, target_rect, text)
                .map(|(gen, hide_win)| (gen_counter, gen, hide_win))
        };
        if let Some((gen_counter, expected_gen, hide_win)) = scheduled {
            if let Some(w) = hide_win {
                let _ = w.hide();
            }
            let app_clone = app.clone();
            NativeTooltip::spawn_delay(gen_counter, expected_gen, move || {
                let app_for_main = app_clone.clone();
                let _ = app_clone.run_on_main_thread(move || {
                    if let Some(ctrl) = app_for_main.try_state::<Arc<NativeOverlayController>>() {
                        ctrl.show_pending_tooltip(&app_for_main, expected_gen);
                    }
                });
            });
        }
    }

    fn show_pending_tooltip(&self, app: &AppHandle, expected_gen: u64) {
        if !self.window.is_visible().unwrap_or(false) {
            return;
        }
        let pending = {
            let mut tip = self.tooltip.lock().unwrap();
            tip.take_ready_if_current(expected_gen)
        };
        let Some(pending) = pending else {
            return;
        };

        let scale = self.state.lock().unwrap().scale;
        let (pixmap, _, _) = self
            .painter
            .lock()
            .unwrap()
            .render_tooltip(&pending.text, scale as f32);
        let phys_w = pixmap.width() as i32;
        let phys_h = pixmap.height() as i32;

        let (owner_x, owner_y, _, _) = get_window_rect(self.hwnd);
        let work_area = self.window.current_monitor().ok().flatten().map(|m| {
            let pos = m.work_area().position;
            let sz = m.work_area().size;
            (pos.x, pos.y, sz.width as i32, sz.height as i32)
        });
        let (x, y) = position_tooltip(
            owner_x,
            owner_y,
            pending.target_rect,
            scale,
            phys_w,
            phys_h,
            work_area,
        );

        let prepared = self
            .tooltip
            .lock()
            .unwrap()
            .ensure_window(app, self.hwnd, pending.key);
        if let Ok((tip_window, tip_hwnd)) = prepared {
            // Show & reapply WS_EX_LAYERED outside any lock, then commit the pixmap.
            reveal_tooltip_window(&tip_window, tip_hwnd, x, y, phys_w, phys_h);
            let _ = self.tooltip.lock().unwrap().present_pixmap(&pixmap);
        }
    }

    fn resize_for_layout(&self, size: OverlaySize, anchor_top: bool) {
        let monitor = self.window.current_monitor().ok().flatten();
        let scale = monitor
            .as_ref()
            .map(|m| m.scale_factor())
            .unwrap_or_else(|| self.window.scale_factor().unwrap_or(1.0));
        let max_work_area_height = monitor
            .as_ref()
            .map(|m| m.work_area().size.height as f64 / m.scale_factor());

        let (old_x, old_y, old_w, old_h) = get_window_rect(self.hwnd);
        let (lw, lh) = {
            let mut guard = self.state.lock().unwrap();
            let (w, h) = overlay_dimensions(size, &guard.usage.layout, max_work_area_height);
            guard.logical_width = w;
            guard.logical_height = h;
            guard.scale = scale;
            (w, h)
        };
        let new_w = (lw * scale).round().max(1.0) as u32;
        let new_h = (lh * scale).round().max(1.0) as u32;

        let (nx, ny) = if let Some(monitor) = monitor {
            let old_pos = PhysicalPosition::new(old_x, old_y);
            let old_size = PhysicalSize::new(old_w.max(1) as u32, old_h.max(1) as u32);
            let new_size = PhysicalSize::new(new_w, new_h);
            let adjusted = if anchor_top {
                top_anchored_position(
                    monitor.work_area().position,
                    monitor.work_area().size,
                    old_pos,
                    old_size,
                    new_size,
                )
            } else {
                anchored_position(
                    monitor.work_area().position,
                    monitor.work_area().size,
                    old_pos,
                    old_size,
                    new_size,
                )
            };
            (adjusted.x, adjusted.y)
        } else {
            (old_x, old_y)
        };

        set_window_pos_rect(self.hwnd, nx, ny, new_w as i32, new_h as i32);
    }

    fn scroll_by(&self, app: &AppHandle, delta_y: f32) {
        let changed = {
            let mut guard = self.state.lock().unwrap();
            if guard.size != OverlaySize::Large || guard.hit_map.max_scroll_y <= 0.0 {
                false
            } else {
                let next =
                    (guard.interaction.scroll_y + delta_y).clamp(0.0, guard.hit_map.max_scroll_y);
                let diff = (next - guard.interaction.scroll_y).abs() > 0.25;
                guard.interaction.scroll_y = next;
                diff
            }
        };
        if changed {
            self.hide_tooltip();
            self.redraw();
            if self.popover.open_window_id().is_some() {
                self.sync_popover(app);
            }
        }
    }

    fn handle_input_event(&self, app: &AppHandle, event: WindowInputEvent) -> CursorKind {
        match event {
            WindowInputEvent::Hover { x, y } => {
                let (changed, cursor, tooltip_hit) = {
                    let mut guard = self.state.lock().unwrap();
                    let scale = guard.scale as f32;
                    let lx = x as f32 / scale;
                    let ly = y as f32 / scale;
                    let hit = guard.hit_map.hit_control(lx, ly);
                    let next_ctrl = hit.map(|h| h.id.clone());
                    let cursor = hit.map(|h| h.cursor).unwrap_or(CursorKind::Arrow);
                    let tooltip_hit = guard.hit_map.hit_tooltip(lx, ly);
                    let changed = !guard.interaction.card_hovered
                        || guard.interaction.hovered_control != next_ctrl;
                    guard.interaction.card_hovered = true;
                    guard.interaction.hovered_control = next_ctrl;
                    (changed, cursor, tooltip_hit)
                };
                if changed {
                    self.redraw();
                }
                if let Some((key, rect, text)) = tooltip_hit {
                    self.schedule_tooltip(app, key, rect, text);
                } else {
                    self.hide_tooltip();
                }
                cursor
            }
            WindowInputEvent::Leave => {
                self.hide_tooltip();
                let changed = {
                    let mut guard = self.state.lock().unwrap();
                    let was = guard.interaction.card_hovered
                        || guard.interaction.hovered_control.is_some()
                        || guard.interaction.pressed_control.is_some();
                    guard.interaction.card_hovered = false;
                    guard.interaction.hovered_control = None;
                    guard.interaction.pressed_control = None;
                    was
                };
                if changed {
                    self.redraw();
                }
                CursorKind::Arrow
            }
            WindowInputEvent::LeftDown { x, y } => {
                self.hide_tooltip();
                let (hit_ctrl, cursor, clear_peek) = {
                    let mut guard = self.state.lock().unwrap();
                    let scale = guard.scale as f32;
                    let lx = x as f32 / scale;
                    let ly = y as f32 / scale;
                    let hit = guard
                        .hit_map
                        .hit_control(lx, ly)
                        .map(|h| (h.id.clone(), h.enabled, h.cursor, h.rect));
                    if let Some((ref id, enabled, cur, _)) = hit {
                        if enabled {
                            guard.interaction.pressed_control = Some(id.clone());
                            guard.interaction.focused_control = Some(id.clone());
                        }
                        (hit, cur, false)
                    } else {
                        guard.interaction.pressed_control = None;
                        let had_peek = guard.interaction.peek_window_id.take().is_some();
                        (None, CursorKind::Arrow, had_peek)
                    }
                };
                if let Some((id, enabled, _, rect)) = hit_ctrl {
                    self.redraw();
                    if enabled {
                        self.activate_control(app, id, Some(rect));
                    }
                } else {
                    if clear_peek {
                        self.popover.close();
                        self.redraw();
                    }
                    // Non-interactive surface -> OS native window drag.
                    let _ = self.window.start_dragging();
                }
                cursor
            }
            WindowInputEvent::LeftUp { .. } => {
                let changed = {
                    let mut guard = self.state.lock().unwrap();
                    guard.interaction.pressed_control.take().is_some()
                };
                if changed {
                    self.redraw();
                }
                CursorKind::Arrow
            }
            WindowInputEvent::RightUp { .. } => {
                self.hide_tooltip();
                self.close_popover(true);
                if let Some(menus) = app.try_state::<OverlayMenus>() {
                    let _ = self.window.popup_menu(&menus.context);
                }
                CursorKind::Arrow
            }
            WindowInputEvent::Wheel { delta } => {
                let step = -(f32::from(delta) / 120.0) * 36.0;
                self.scroll_by(app, step);
                CursorKind::Arrow
            }
            WindowInputEvent::Key(key) => {
                match key {
                    KeyEvent::Tab { shift } => {
                        self.hide_tooltip();
                        let changed = {
                            let mut guard = self.state.lock().unwrap();
                            let next = guard
                                .hit_map
                                .next_focus(guard.interaction.focused_control.as_ref(), shift);
                            let c = guard.interaction.focused_control != next;
                            guard.interaction.focused_control = next;
                            c
                        };
                        if changed {
                            self.redraw();
                        }
                    }
                    KeyEvent::Enter | KeyEvent::Space => {
                        self.hide_tooltip();
                        let focused = {
                            let guard = self.state.lock().unwrap();
                            guard.interaction.focused_control.clone().and_then(|id| {
                                guard
                                    .hit_map
                                    .controls
                                    .iter()
                                    .find(|c| c.id == id && c.enabled)
                                    .map(|c| (id, c.rect))
                            })
                        };
                        if let Some((id, rect)) = focused {
                            self.activate_control(app, id, Some(rect));
                        }
                    }
                    KeyEvent::ContextMenu => {
                        self.hide_tooltip();
                        self.close_popover(true);
                        if let Some(menus) = app.try_state::<OverlayMenus>() {
                            let _ = self.window.popup_menu(&menus.context);
                        }
                    }
                    KeyEvent::Escape => {
                        self.hide_tooltip();
                        let was_pop = self.popover.close();
                        let changed = {
                            let mut guard = self.state.lock().unwrap();
                            let a = guard.interaction.peek_window_id.take().is_some();
                            let b = guard.interaction.focused_control.take().is_some();
                            a || b || was_pop
                        };
                        if changed {
                            self.redraw();
                        }
                    }
                    KeyEvent::Up => self.scroll_by(app, -36.0),
                    KeyEvent::Down => self.scroll_by(app, 36.0),
                    KeyEvent::PageUp => self.scroll_by(app, -180.0),
                    KeyEvent::PageDown => self.scroll_by(app, 180.0),
                }
                CursorKind::Arrow
            }
            WindowInputEvent::DragEnded { x, y } => {
                if let Some(state) = app.try_state::<AppState>() {
                    if should_persist_window_position(self.window.is_minimized().unwrap_or(false)) {
                        let _ = state.settings.set_window_position(StoredPosition { x, y });
                    }
                }
                CursorKind::Arrow
            }
            WindowInputEvent::DpiChanged { dpi, x, y } => {
                self.hide_tooltip();
                self.close_popover(true);
                let new_scale = f64::from(dpi) / 96.0;
                let (phys_w, phys_h) = {
                    let mut guard = self.state.lock().unwrap();
                    guard.scale = new_scale;
                    (
                        (guard.logical_width * new_scale).round().max(1.0) as i32,
                        (guard.logical_height * new_scale).round().max(1.0) as i32,
                    )
                };
                if let Ok(mut painter) = self.painter.lock() {
                    painter.clear_glyph_cache();
                }
                // Never use OS suggestedRect dimensions (prevents double-scaling on 2x monitors).
                set_window_pos_rect(self.hwnd, x, y, phys_w, phys_h);
                self.redraw();
                CursorKind::Arrow
            }
        }
    }

    fn set_peek_open(&self, app: &AppHandle, window_id: String, requested_open: Option<bool>) {
        let open = {
            let mut state = self.state.lock().unwrap();
            let current = state.interaction.peek_window_id.as_deref() == Some(window_id.as_str());
            let open = requested_open.unwrap_or(!current);
            if open == current {
                return;
            }
            state.interaction.peek_window_id = open.then_some(window_id);
            open
        };
        self.redraw();
        if open {
            self.sync_popover(app);
        } else {
            self.popover.close();
        }
    }

    fn activate_control(&self, app: &AppHandle, id: ControlId, rect: Option<LogicalRect>) {
        match id {
            ControlId::MoreMenu => {
                self.close_popover(true);
                if let Some(menus) = app.try_state::<OverlayMenus>() {
                    if let Some(r) = rect {
                        let _ = self.window.popup_menu_at(
                            &menus.context,
                            LogicalPosition::new(f64::from(r.x), f64::from(r.bottom())),
                        );
                    } else {
                        let _ = self.window.popup_menu(&menus.context);
                    }
                }
            }
            ControlId::OpenSettings => {
                self.close_popover(true);
                crate::show_settings_window(app, None);
            }
            ControlId::ProviderChip(provider) => {
                let currently_active = {
                    let guard = self.state.lock().unwrap();
                    guard.saved_display_providers.contains(&provider)
                };
                let _ =
                    crate::apply_display_provider_toggle(app, provider, !currently_active, true);
            }
            ControlId::PeekToggle(window_id) => {
                self.set_peek_open(app, window_id, None);
            }
            ControlId::ConsentGrant(provider) => {
                let language = {
                    let mut guard = self.state.lock().unwrap();
                    let entry = guard.ui_ctx.entry(provider).or_default();
                    entry.consent_pending = true;
                    entry.consent_error = None;
                    guard.language
                };
                self.redraw();

                let result = if let Some(state) = app.try_state::<AppState>() {
                    match state.settings.set_provider_oauth_consent(provider, true) {
                        Ok(()) => {
                            state.usage.config_changed(provider);
                            Ok(())
                        }
                        Err(err) => Err(err),
                    }
                } else {
                    Err("앱 상태를 찾을 수 없습니다.".to_string())
                };

                {
                    let mut guard = self.state.lock().unwrap();
                    let entry = guard.ui_ctx.entry(provider).or_default();
                    entry.consent_pending = false;
                    if let Err(err) = result {
                        entry.consent_error = Some(match language {
                            Language::Ko => err,
                            Language::En => "Couldn't save consent.".to_string(),
                        });
                    }
                }
                self.redraw();
            }
            ControlId::CliChoose(provider) => {
                let language = self.state.lock().unwrap().language;
                let name = provider_display_name(provider);
                let title = match language {
                    Language::Ko => format!("{name} CLI 실행 파일 선택"),
                    Language::En => format!("Choose the {name} CLI executable"),
                };
                let owner_hwnd = self.hwnd;
                let app_clone = app.clone();
                std::thread::Builder::new()
                    .name("overlay-cli-picker".to_string())
                    .spawn(move || {
                        if let Some(path) = pick_file_dialog(owner_hwnd, &title) {
                            apply_selected_cli_path(app_clone, provider, path);
                        }
                    })
                    .ok();
            }
            ControlId::CliAuto(provider) => {
                let language = {
                    let mut guard = self.state.lock().unwrap();
                    let entry = guard.ui_ctx.entry(provider).or_default();
                    entry.cli_pending = true;
                    entry.cli_error = None;
                    guard.language
                };
                self.redraw();

                let result = if let Some(state) = app.try_state::<AppState>() {
                    match state.settings.set_provider_executable(provider, None) {
                        Ok(()) => {
                            state.usage.config_changed(provider);
                            Ok(())
                        }
                        Err(err) => Err(err),
                    }
                } else {
                    Err("앱 상태를 찾을 수 없습니다.".to_string())
                };

                {
                    let mut guard = self.state.lock().unwrap();
                    let entry = guard.ui_ctx.entry(provider).or_default();
                    entry.cli_pending = false;
                    match result {
                        Ok(()) => {
                            entry.configured_cli_path = None;
                            entry.cli_error = None;
                        }
                        Err(err) => {
                            entry.cli_error =
                                Some(cli_action_error_message(provider, &err, language));
                        }
                    }
                }
                self.redraw();
            }
            ControlId::PopoverLegend | ControlId::PopoverWeeklyPlan => {}
        }
    }
}

fn provider_display_name(provider: ProviderId) -> &'static str {
    provider.display_name()
}

fn cli_action_error_message(provider: ProviderId, error: &str, language: Language) -> String {
    if language == Language::Ko && !error.is_empty() {
        return error.to_string();
    }
    let name = provider_display_name(provider);
    match language {
        Language::Ko => format!("{name} CLI 설정을 변경하지 못했습니다."),
        Language::En => format!("Couldn't change the {name} CLI setting."),
    }
}

fn initial_ui_ctx(settings: &SettingsStore) -> HashMap<ProviderId, ProviderUiContext> {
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

fn apply_selected_cli_path(app: AppHandle, provider: ProviderId, path: PathBuf) {
    let app_start = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(ctrl) = app_start.try_state::<Arc<NativeOverlayController>>() {
            if let Ok(mut guard) = ctrl.state.lock() {
                let entry = guard.ui_ctx.entry(provider).or_default();
                entry.cli_pending = true;
                entry.cli_error = None;
            }
            ctrl.redraw();
        }
    });

    std::thread::Builder::new()
        .name("overlay-cli-inspect".to_string())
        .spawn(move || {
            let path_string = path.to_string_lossy().into_owned();
            let result = if let Some(state) = app.try_state::<AppState>() {
                state
                    .usage
                    .inspect_cli(provider, Some(path.clone()))
                    .and_then(|_| state.settings.set_provider_executable(provider, Some(path)))
                    .map(|()| {
                        state.usage.config_changed(provider);
                    })
            } else {
                Err("앱 상태를 찾을 수 없습니다.".to_string())
            };

            let app_done = app.clone();
            let _ = app.run_on_main_thread(move || {
                if let Some(ctrl) = app_done.try_state::<Arc<NativeOverlayController>>() {
                    {
                        let mut guard = ctrl.state.lock().unwrap();
                        let language = guard.language;
                        let entry = guard.ui_ctx.entry(provider).or_default();
                        entry.cli_pending = false;
                        match result {
                            Ok(()) => {
                                entry.configured_cli_path = Some(path_string);
                                entry.cli_error = None;
                            }
                            Err(err) => {
                                entry.cli_error =
                                    Some(cli_action_error_message(provider, &err, language));
                            }
                        }
                    }
                    ctrl.redraw();
                }
            });
        })
        .ok();
}

fn opacity_to_alpha(opacity_pct: u8) -> u8 {
    let pct = f64::from(opacity_pct.clamp(10, 100));
    ((pct / 100.0) * 255.0).round().clamp(25.0, 255.0) as u8
}

fn compute_initial_position(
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

pub fn notify_usage_changed(app: &AppHandle, usage: UsageViewState) {
    let app_clone = app.clone();
    // Early provider updates may arrive while setup is building the native
    // window. Resolve its controller after the main thread finishes setup.
    let _ = app.run_on_main_thread(move || {
        if let Some(ctrl) = app_clone.try_state::<Arc<NativeOverlayController>>() {
            ctrl.on_usage_changed(&app_clone, usage);
        }
    });
}

pub fn notify_pace_changed(app: &AppHandle) {
    let app_clone = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let (Some(ctrl), Some(state)) = (
            app_clone.try_state::<Arc<NativeOverlayController>>(),
            app_clone.try_state::<AppState>(),
        ) {
            ctrl.on_pace_changed(&app_clone, state.pace.state());
        }
    });
}

pub fn notify_size_changed(app: &AppHandle, size: OverlaySize) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let _ = app.run_on_main_thread(move || ctrl.on_size_changed(size));
}

pub fn notify_display_providers_changed(app: &AppHandle, saved: Vec<ProviderId>) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let _ = app.run_on_main_thread(move || ctrl.on_display_providers_changed(saved));
}

pub fn notify_language_changed(app: &AppHandle, language: Language) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let app_clone = app.clone();
    let _ = app.run_on_main_thread(move || ctrl.on_language_changed(&app_clone, language));
}

pub fn notify_appearance_update(app: &AppHandle, update: OverlayAppearanceUpdate) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let _ = app.run_on_main_thread(move || ctrl.on_appearance_update(update));
}

pub fn notify_settings_saved(app: &AppHandle, settings: &SettingsStore) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let settings = settings.clone();
    let _ = app.run_on_main_thread(move || ctrl.on_settings_saved(&settings));
}

pub fn close_popover(app: &AppHandle, clear_peek: bool) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let _ = app.run_on_main_thread(move || ctrl.close_popover(clear_peek));
}

pub fn show_main(app: &AppHandle) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let app_clone = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(state) = app_clone.try_state::<AppState>() {
            ctrl.show_and_reveal(&state.settings);
        }
    });
}

pub fn hide_main(app: &AppHandle) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let _ = app.run_on_main_thread(move || ctrl.hide());
}

pub fn toggle_main(app: &AppHandle) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let app_clone = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(state) = app_clone.try_state::<AppState>() {
            ctrl.toggle_visibility(&state.settings);
        }
    });
}
