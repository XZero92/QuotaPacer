//! macOS native overlay controller (`tauri::Window` without WKWebView).
//!
//! Renders Small, Middle, and Large overlays with the shared CPU `OverlayPainter` into a
//! `SurfaceView`, together with `MacNativeLanePopover` and `macos_tooltip`. AppKit objects stay
//! in thread-locals on the main thread. They are cloned out before use because AppKit calls back
//! into the views synchronously.

#![cfg(target_os = "macos")]

use crate::context_menu::{self, WhileOpen};
use crate::lane_popover::{LaneAnchor, PopoverSide};
use crate::native_overlay::a11y::{
    build_large_a11y_tree, build_middle_a11y_tree, build_small_a11y_tree,
};
use crate::native_overlay::layout::{
    ControlId, CursorKind, KeyEvent, LogicalRect, OverlayHitMap, WindowInputEvent,
};
use crate::native_overlay::mac_surface::{set_window_rect, InputOutcome, SurfaceView};
use crate::native_overlay::macos_popover::MacNativeLanePopover;
use crate::native_overlay::macos_tooltip::{hide_tooltip_panel, show_tooltip_panel};
use crate::native_overlay::painter::{OverlayPainter, PaintInteraction};
use crate::native_overlay::state::{
    cli_action_error_message, compute_initial_position, initial_ui_ctx, opacity_to_alpha,
    provider_display_name, OverlayRenderState,
};
use crate::native_overlay::tooltip::{position_tooltip, HoverTooltip};
use crate::native_overlay::transitions::TransitionTracker;
use crate::overlay_model::{
    build_lane_drawer, build_large_overlay, build_middle_overlay, build_small_overlay, ClockContext,
};
use crate::pace::PaceViewState;
use crate::settings::{Language, OverlaySize, SettingsStore, StoredPosition};
use crate::usage::{ProviderId, UsageViewState};
use crate::{
    anchored_position, overlay_dimensions, should_hide_main_window, should_persist_window_position,
    top_anchored_position, AppState, OverlayAppearanceUpdate, OverlayMenus,
};
use accesskit::Action;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::NSWindow;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{
    AppHandle, LogicalPosition, Manager, Monitor, PhysicalPosition, PhysicalSize, Window,
    WindowEvent,
};
use tauri_plugin_dialog::DialogExt;

#[derive(Clone)]
struct MainHost {
    window: Retained<NSWindow>,
    view: Retained<SurfaceView>,
}

thread_local! {
    static MAIN_HOST: RefCell<Option<MainHost>> = const { RefCell::new(None) };
}

fn main_host() -> Option<MainHost> {
    MAIN_HOST.with(|cell| cell.borrow().clone())
}

/// Moves the overlay to its saved position, or to the default corner, and returns the scale factor
/// of the monitor it lands on.
///
/// Physical coordinates on macOS use the scale of the monitor they lie on, which can differ from
/// the scale of the monitor the window is on now.
fn place_at_saved_position(
    window: &Window,
    native_window: &NSWindow,
    settings: &SettingsStore,
    (width, height): (f64, f64),
    mtm: MainThreadMarker,
) -> f64 {
    let position_at = |scale: f64| {
        compute_initial_position(
            window,
            settings,
            (width * scale).round().max(1.0) as i32,
            (height * scale).round().max(1.0) as i32,
        )
    };
    let window_scale = window.scale_factor().unwrap_or(1.0).max(1.0);
    let estimate = position_at(window_scale);
    let scale = window
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .find(|monitor| {
            let area = monitor.work_area();
            let (x, y) = (estimate.0 - area.position.x, estimate.1 - area.position.y);
            x >= 0 && y >= 0 && x < area.size.width as i32 && y < area.size.height as i32
        })
        .map_or(window_scale, |monitor| monitor.scale_factor().max(1.0));
    set_window_rect(
        native_window,
        position_at(scale),
        (width, height),
        scale,
        mtm,
    );
    scale
}

/// The `NSWindow` behind a Tauri window. Only the main thread may ask for it.
pub(crate) fn ns_window(window: &Window) -> Result<(Retained<NSWindow>, MainThreadMarker), String> {
    let mtm = MainThreadMarker::new().ok_or("AppKit windows belong to the main thread")?;
    let pointer = window.ns_window().map_err(|error| error.to_string())?;
    // SAFETY: Tauri returns its live NSWindow, and this is the main thread.
    unsafe { Retained::retain(pointer.cast::<NSWindow>()) }
        .map(|window| (window, mtm))
        .ok_or_else(|| "the window has no NSWindow".to_string())
}

pub struct NativeOverlayController {
    app: AppHandle,
    window: Window,
    state: Mutex<OverlayRenderState>,
    painter: Mutex<OverlayPainter>,
    tooltip: Mutex<HoverTooltip>,
    popover: MacNativeLanePopover,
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

        let (native_window, mtm) = ns_window(&window)?;
        let content = native_window
            .contentView()
            .ok_or("the overlay window has no content view")?;
        let view = SurfaceView::install(&content, mtm);
        view.take_key_events();

        let max_work_area_height = window
            .current_monitor()
            .ok()
            .flatten()
            .map(|m| m.work_area().size.height as f64 / m.scale_factor());
        let (logical_width, logical_height) =
            overlay_dimensions(size, &initial_usage.layout, max_work_area_height);

        let scale = place_at_saved_position(
            &window,
            &native_window,
            settings,
            (logical_width, logical_height),
            mtm,
        );

        let app_for_a11y = app.clone();
        view.attach_a11y(
            "QuotaPacer",
            Arc::new(move |action, ctrl_id, _| {
                if let Some(ctrl) = app_for_a11y.try_state::<Arc<NativeOverlayController>>() {
                    ctrl.handle_a11y_action(&app_for_a11y, action, ctrl_id);
                }
            }),
        );

        let resource_dir = app.path().resource_dir().ok();
        let painter = OverlayPainter::new(resource_dir.as_deref());

        let controller = Arc::new(Self {
            app: app.clone(),
            window: window.clone(),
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
            tooltip: Mutex::new(HoverTooltip::new()),
            popover: MacNativeLanePopover::new(),
            animating: Arc::new(AtomicBool::new(false)),
        });

        {
            let app_for_input = app.clone();
            let ctrl_for_input = Arc::clone(&controller);
            let ctrl_for_scale = Arc::clone(&controller);
            view.set_handlers(
                move |event| ctrl_for_input.handle_input_event(&app_for_input, event),
                move |new_scale| ctrl_for_scale.on_scale_factor_changed(new_scale),
                // Tauri reports the main window's focus below.
                |_| {},
            );
        }
        MAIN_HOST.with(|cell| {
            *cell.borrow_mut() = Some(MainHost {
                window: native_window,
                view,
            });
        });

        // Install Tauri window lifecycle handler (CloseRequested -> hide, Moved -> save
        // position, Focused -> tooltip hide & popover light-dismiss).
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
                ctrl_for_ev.on_main_focus_changed(*focused);
                ctrl_for_ev.on_popover_focus_changed(&app_for_ev, PopoverSide::Main, *focused);
            }
            _ => {}
        });

        // Paint first frame before showing so the window never flashes uninitialized pixels.
        controller.redraw();
        let _ = window.show();

        Ok(controller)
    }

    pub fn main_window_rect(
        &self,
    ) -> Option<(PhysicalPosition<i32>, PhysicalSize<u32>, Option<Monitor>)> {
        if !self.window.is_visible().unwrap_or(false) || self.window.is_minimized().unwrap_or(false)
        {
            return None;
        }
        let pos = self.window.outer_position().ok()?;
        let size = self.window.outer_size().ok()?;
        if size.width == 0 || size.height == 0 {
            return None;
        }
        let monitor = self.window.current_monitor().ok().flatten();
        Some((pos, size, monitor))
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

        if let Some(host) = main_host() {
            if let Err(error) = host.view.present(pixmap) {
                eprintln!("[QuotaPacer] overlay presentation failed: {error}");
            }
            host.view.set_opacity(group_alpha);
            host.view.update_a11y(a11y_snap);
        }
        drop(painter);

        let clamped_scroll = interaction.scroll_y.clamp(0.0, hit_map.max_scroll_y);
        let mut transitions_active = false;
        if let Ok(mut guard) = self.state.lock() {
            guard.interaction.scroll_y = clamped_scroll;
            guard.hit_map = hit_map;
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

    fn on_scale_factor_changed(&self, new_scale: f64) {
        let new_scale = new_scale.max(1.0);
        let changed = {
            let mut guard = self.state.lock().unwrap();
            if (guard.scale - new_scale).abs() < 1e-3 {
                false
            } else {
                guard.scale = new_scale;
                true
            }
        };
        if changed {
            self.hide_tooltip();
            self.close_popover(true);
            if let Ok(mut painter) = self.painter.lock() {
                painter.clear_glyph_cache();
            }
            self.redraw();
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
            if let Some(host) = main_host() {
                host.view.set_opacity(alpha);
            }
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
        if let (Some(host), Some(mtm)) = (main_host(), MainThreadMarker::new()) {
            let size = host.window.frame().size;
            place_at_saved_position(
                &self.window,
                &host.window,
                settings,
                (size.width, size.height),
                mtm,
            );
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

    fn on_main_focus_changed(&self, focused: bool) {
        let changed = self
            .state
            .lock()
            .is_ok_and(|mut g| g.interaction.window_focus_changed(focused));
        if changed {
            self.redraw();
        }
    }

    pub fn on_popover_focus_changed(&self, app: &AppHandle, side: PopoverSide, focused: bool) {
        if side == PopoverSide::Popover {
            self.popover.on_window_focus_changed(focused, &self.painter);
        }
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

    pub fn on_popover_scale_changed(&self, new_scale: f64) {
        self.popover.on_scale_changed(new_scale, &self.painter);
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

        let (Some(host), Ok(overlay_pos), Ok(Some(monitor))) = (
            main_host(),
            self.window.outer_position(),
            self.window.current_monitor(),
        ) else {
            return;
        };
        let work_area = monitor.work_area();
        let shown = self.popover.show_or_update(
            app,
            &host.window,
            overlay_pos,
            scale,
            LaneAnchor { top, bottom },
            (work_area.position, work_area.size),
            drawer,
            &self.painter,
        );
        if let Err(error) = shown {
            eprintln!("[QuotaPacer] lane popover failed: {error}");
        }
    }

    fn handle_a11y_action(&self, app: &AppHandle, action: Action, id: ControlId) {
        match action {
            Action::Focus => {
                let changed = {
                    let mut guard = self.state.lock().unwrap();
                    let c = guard.interaction.focused_control.as_ref() != Some(&id);
                    guard.interaction.focused_control = Some(id);
                    // Assistive-technology focus is shown like keyboard focus.
                    guard.interaction.keyboard_input() || c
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
        let should_hide = self.tooltip.lock().map(|mut t| t.cancel()).unwrap_or(false);
        if should_hide {
            hide_tooltip_panel();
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
                .map(|(gen, should_hide)| (gen_counter, gen, should_hide))
        };
        if let Some((gen_counter, expected_gen, should_hide)) = scheduled {
            if should_hide {
                hide_tooltip_panel();
            }
            let app_clone = app.clone();
            HoverTooltip::spawn_delay(gen_counter, expected_gen, move || {
                let app_for_main = app_clone.clone();
                let _ = app_clone.run_on_main_thread(move || {
                    if let Some(ctrl) = app_for_main.try_state::<Arc<NativeOverlayController>>() {
                        ctrl.show_pending_tooltip(expected_gen);
                    }
                });
            });
        }
    }

    fn show_pending_tooltip(&self, expected_gen: u64) {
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

        let scale = self.state.lock().unwrap().scale.max(1.0);
        let (pixmap, lw, lh) = self
            .painter
            .lock()
            .unwrap()
            .render_tooltip(&pending.text, scale as f32);
        let phys_w = pixmap.width() as i32;
        let phys_h = pixmap.height() as i32;

        let owner_pos = self
            .window
            .outer_position()
            .unwrap_or(PhysicalPosition::new(0, 0));
        let work_area = self.window.current_monitor().ok().flatten().map(|m| {
            let pos = m.work_area().position;
            let sz = m.work_area().size;
            (pos.x, pos.y, sz.width as i32, sz.height as i32)
        });
        let screen_pos = position_tooltip(
            owner_pos.x,
            owner_pos.y,
            pending.target_rect,
            scale,
            phys_w,
            phys_h,
            work_area,
        );

        if let Some(host) = main_host() {
            if let Ok(mut tip) = self.tooltip.lock() {
                tip.mark_shown(pending.key);
            }
            show_tooltip_panel(
                &host.window,
                &pixmap,
                screen_pos,
                (f64::from(lw), f64::from(lh)),
                scale,
            );
        }
    }

    fn resize_for_layout(&self, size: OverlaySize, anchor_top: bool) {
        let monitor = self.window.current_monitor().ok().flatten();
        let scale = self.window.scale_factor().unwrap_or(1.0).max(1.0);
        let max_work_area_height = monitor
            .as_ref()
            .map(|m| m.work_area().size.height as f64 / m.scale_factor());

        let old_pos = self.window.outer_position().ok();
        let old_size = self.window.outer_size().ok();

        let (lw, lh) = {
            let mut guard = self.state.lock().unwrap();
            let (w, h) = overlay_dimensions(size, &guard.usage.layout, max_work_area_height);
            guard.logical_width = w;
            guard.logical_height = h;
            guard.scale = scale;
            (w, h)
        };
        let new_size = PhysicalSize::new(
            (lw * scale).round().max(1.0) as u32,
            (lh * scale).round().max(1.0) as u32,
        );

        let (Some(host), Some(mtm), Some(old_pos)) =
            (main_host(), MainThreadMarker::new(), old_pos)
        else {
            return;
        };
        let position = match (monitor, old_size) {
            (Some(monitor), Some(old_size)) => {
                let work_area = monitor.work_area();
                let anchored = if anchor_top {
                    top_anchored_position
                } else {
                    anchored_position
                };
                anchored(
                    work_area.position,
                    work_area.size,
                    old_pos,
                    old_size,
                    new_size,
                )
            }
            _ => old_pos,
        };
        set_window_rect(&host.window, (position.x, position.y), (lw, lh), scale, mtm);
    }

    /// Shows the context menu at `position` in the window, or at the pointer for `None`.
    fn show_menu(&self, app: &AppHandle, position: Option<LogicalPosition<f64>>) {
        if let Some(menus) = app.try_state::<OverlayMenus>() {
            let _ = context_menu::popup(&self.window, &menus.context, position, WhileOpen::Close);
        }
        // AppKit tracked the menu in its own event loop, so the view never saw the button
        // release or the pointer leaving.
        let inside = main_host().is_some_and(|host| host.view.contains_pointer());
        if let Ok(mut guard) = self.state.lock() {
            guard.interaction.pressed_control = None;
            if !inside {
                guard.interaction.card_hovered = false;
                guard.interaction.hovered_control = None;
            }
        }
        self.redraw();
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

    fn handle_input_event(&self, app: &AppHandle, event: WindowInputEvent) -> InputOutcome {
        match event {
            WindowInputEvent::Hover { x, y } => {
                let (changed, cursor, tooltip_hit) = {
                    let mut guard = self.state.lock().unwrap();
                    let scale = guard.scale.max(1.0) as f32;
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
                InputOutcome {
                    cursor,
                    begin_drag: false,
                }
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
                InputOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
            WindowInputEvent::LeftDown { x, y } => {
                self.hide_tooltip();
                let (hit_ctrl, cursor, clear_peek, ring_hidden) = {
                    let mut guard = self.state.lock().unwrap();
                    let scale = guard.scale.max(1.0) as f32;
                    let lx = x as f32 / scale;
                    let ly = y as f32 / scale;
                    let hit = guard
                        .hit_map
                        .hit_control(lx, ly)
                        .map(|h| (h.id.clone(), h.enabled, h.cursor, h.rect));
                    // A press moves focus like the WebView's buttons, without a focus ring.
                    if let Some((ref id, enabled, cur, _)) = hit {
                        if enabled {
                            guard.interaction.pressed_control = Some(id.clone());
                        }
                        guard
                            .interaction
                            .focus_by_pointer(enabled.then(|| id.clone()));
                        (hit, cur, false, false)
                    } else {
                        guard.interaction.pressed_control = None;
                        let ring_hidden = guard.interaction.focus_by_pointer(None);
                        let had_peek = guard.interaction.peek_window_id.take().is_some();
                        (None, CursorKind::Arrow, had_peek, ring_hidden)
                    }
                };
                if let Some((id, enabled, _, rect)) = hit_ctrl {
                    self.redraw();
                    if enabled {
                        self.activate_control(app, id, Some(rect));
                    }
                    InputOutcome {
                        cursor,
                        begin_drag: false,
                    }
                } else {
                    if clear_peek {
                        self.popover.close();
                    }
                    if clear_peek || ring_hidden {
                        self.redraw();
                    }
                    InputOutcome {
                        cursor,
                        begin_drag: true,
                    }
                }
            }
            WindowInputEvent::LeftUp { .. } => {
                let changed = {
                    let mut guard = self.state.lock().unwrap();
                    guard.interaction.pressed_control.take().is_some()
                };
                if changed {
                    self.redraw();
                }
                InputOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
            WindowInputEvent::RightUp { .. } => {
                self.hide_tooltip();
                self.close_popover(true);
                self.show_menu(app, None);
                InputOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
            WindowInputEvent::Wheel { delta } => {
                let step = -(f32::from(delta) / 120.0) * 36.0;
                self.scroll_by(app, step);
                InputOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
            WindowInputEvent::Key(key) => {
                let ring_shown = self.state.lock().unwrap().interaction.keyboard_input();
                // Tab and Escape repaint below once focus has moved or cleared.
                if ring_shown && !matches!(key, KeyEvent::Tab { .. } | KeyEvent::Escape) {
                    self.redraw();
                }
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
                        if changed || ring_shown {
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
                        self.show_menu(app, None);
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
                    KeyEvent::Left
                    | KeyEvent::Right
                    | KeyEvent::Home
                    | KeyEvent::End
                    | KeyEvent::Save => {}
                }
                InputOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
            WindowInputEvent::DragEnded { .. }
            | WindowInputEvent::DpiChanged { .. }
            | WindowInputEvent::MenuIdle => InputOutcome {
                cursor: CursorKind::Arrow,
                begin_drag: false,
            },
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
                self.show_menu(
                    app,
                    rect.map(|r| LogicalPosition::new(f64::from(r.x), f64::from(r.bottom()))),
                );
            }
            ControlId::HiddenRisk => {
                let risky = {
                    let guard = self.state.lock().unwrap();
                    let visible = guard.usage.layout.display_providers.clone();
                    crate::overlay_model::hidden_providers_with_exhaustion_risk(
                        &guard.usage,
                        &guard.pace,
                        &visible,
                    )
                };
                for provider in risky {
                    let _ = crate::apply_display_provider_toggle(app, provider, true, true);
                }
            }
            ControlId::OpenSettings => {
                self.close_popover(true);
                crate::show_settings_window(app, Some("services".to_string()));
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
                let app_clone = app.clone();
                // Without a parent the panel opens on its own; as a sheet it would hang off an
                // overlay that can be only 56 points tall.
                app.dialog().file().set_title(title).pick_file(move |path| {
                    if let Some(Ok(path)) = path.map(|path| path.into_path()) {
                        apply_selected_cli_path(app_clone, provider, path);
                    }
                });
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
            ControlId::PopoverLegend | ControlId::PopoverWeeklyPlan | ControlId::Settings(_) => {}
        }
    }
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

pub fn notify_usage_changed(app: &AppHandle, usage: UsageViewState) {
    let app_clone = app.clone();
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

pub fn notify_refresh_started(app: &AppHandle) {
    let app_clone = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(ctrl) = app_clone.try_state::<Arc<NativeOverlayController>>() {
            if let Ok(mut guard) = ctrl.state.lock() {
                guard.transitions.trigger_pulse(
                    crate::native_overlay::transitions::TransitionKey::RefreshPulse,
                    crate::native_overlay::transitions::DURATION_REFRESH_PULSE_MS,
                    Instant::now(),
                );
            }
            ctrl.redraw();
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
