//! Linux native overlay controller (`tauri::Window` without WebKitGTK).
//!
//! Renders Small, Middle, and Large overlays using the shared CPU `OverlayPainter`
//! (`tiny-skia` + `cosmic-text`) into a GTK3 `DrawingArea` backed by a reusable
//! `cairo::ImageSurface(Format::ARgb32)` (`Operator::Source` / `paint_with_alpha`).
//! All GTK3 / GDK / Cairo objects stay strictly thread-local on the GTK main thread.

#![cfg(target_os = "linux")]

use crate::native_overlay::gtk_layer_shell;
use crate::native_overlay::gtk_presenter::{
    apply_rounded_input_shape, configure_transparent_gtk_window, connect_drawing_area_events,
    is_wayland_display, pick_cli_file_async, CairoPresenter, InputDispatchOutcome,
};
use crate::native_overlay::layout::{
    ControlId, CursorKind, KeyEvent, LogicalRect, OverlayHitMap, WindowInputEvent,
};
use crate::native_overlay::painter::{OverlayPainter, PaintInteraction};
use crate::native_overlay::state::{
    cli_action_error_message, compute_initial_position, initial_ui_ctx, opacity_to_alpha,
    provider_display_name, OverlayRenderState,
};
use crate::native_overlay::transitions::TransitionTracker;
use crate::overlay_model::{
    build_large_overlay, build_middle_overlay, build_small_overlay, ClockContext,
};
use crate::pace::PaceViewState;
use crate::settings::{Language, OverlaySize, SettingsStore, StoredPosition};
use crate::usage::{ProviderId, UsageViewState};
use crate::{
    anchored_position, overlay_dimensions, should_hide_main_window, should_persist_window_position,
    top_anchored_position, AppState, OverlayAppearanceUpdate, OverlayMenus,
};
use gtk::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{
    AppHandle, LogicalPosition, LogicalSize, Manager, Monitor, PhysicalPosition, PhysicalSize,
    Window, WindowEvent,
};

const OVERLAY_CORNER_RADIUS: i32 = 14;

struct MainGtkHost {
    gtk_window: gtk::ApplicationWindow,
    presenter: CairoPresenter,
    layer_shell_active: bool,
    last_shape_size: (i32, i32),
}

thread_local! {
    static MAIN_GTK_HOST: RefCell<Option<MainGtkHost>> = const { RefCell::new(None) };
}

fn with_main_gtk_host<R>(f: impl FnOnce(&mut MainGtkHost) -> R) -> Option<R> {
    MAIN_GTK_HOST.with(|cell| {
        let mut borrow = cell.borrow_mut();
        borrow.as_mut().map(f)
    })
}

pub struct NativeOverlayController {
    app: AppHandle,
    window: Window,
    state: Mutex<OverlayRenderState>,
    painter: Mutex<OverlayPainter>,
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

        let gtk_window = window
            .gtk_window()
            .map_err(|e| format!("failed to obtain gtk_window: {e}"))?;
        let vbox = window
            .default_vbox()
            .map_err(|e| format!("failed to obtain default_vbox: {e}"))?;

        configure_transparent_gtk_window(gtk_window.upcast_ref::<gtk::Window>());
        gtk_window.set_skip_pager_hint(true);

        // Runtime-detected optional gtk-layer-shell (active only on KDE/wlroots Wayland;
        // no-op on X11 and GNOME Mutter Wayland).
        let layer_shell_active = gtk_layer_shell::try_attach_overlay(&gtk_window);

        let presenter = CairoPresenter::new();
        let drawing_area = presenter.widget().clone();
        vbox.pack_start(&drawing_area, true, true, 0);
        drawing_area.show();

        let scale =
            f64::from(drawing_area.scale_factor().max(1)).max(window.scale_factor().unwrap_or(1.0));
        let max_work_area_height = window
            .current_monitor()
            .ok()
            .flatten()
            .map(|m| m.work_area().size.height as f64 / m.scale_factor());
        let (logical_width, logical_height) =
            overlay_dimensions(size, &initial_usage.layout, max_work_area_height);

        let lw_i32 = logical_width.round().max(1.0) as i32;
        let lh_i32 = logical_height.round().max(1.0) as i32;
        drawing_area.set_size_request(lw_i32, lh_i32);
        gtk_window.set_size_request(lw_i32, lh_i32);
        gtk_window.resize(lw_i32, lh_i32);
        let _ = window.set_size(LogicalSize::new(logical_width, logical_height));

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
            animating: Arc::new(AtomicBool::new(false)),
        });

        // Connect GTK3 input & scale-factor events before showing.
        {
            let app_for_input = app.clone();
            let ctrl_for_input = Arc::clone(&controller);
            let ctrl_for_scale = Arc::clone(&controller);
            connect_drawing_area_events(
                &drawing_area,
                gtk_window.clone().upcast::<gtk::Window>(),
                move |ev| ctrl_for_input.handle_input_event(&app_for_input, ev),
                move |new_scale| ctrl_for_scale.on_scale_factor_changed(new_scale),
            );
        }

        // Re-apply rounded input shape whenever the GTK window realizes or changes allocation.
        {
            let ctrl_for_realize = Arc::clone(&controller);
            gtk_window.connect_realize(move |win| {
                let (lw, lh) = ctrl_for_realize
                    .state
                    .lock()
                    .map(|g| {
                        (
                            g.logical_width.round().max(1.0) as i32,
                            g.logical_height.round().max(1.0) as i32,
                        )
                    })
                    .unwrap_or((300, 72));
                apply_rounded_input_shape(
                    win.upcast_ref::<gtk::Window>(),
                    0,
                    0,
                    lw,
                    lh,
                    OVERLAY_CORNER_RADIUS,
                );
            });
        }

        MAIN_GTK_HOST.with(|cell| {
            *cell.borrow_mut() = Some(MainGtkHost {
                gtk_window: gtk_window.clone(),
                presenter,
                layer_shell_active,
                last_shape_size: (0, 0),
            });
        });

        // Position before show (X11; Wayland xdg-shell ignores global move, layer-shell uses anchors).
        if !layer_shell_active && !is_wayland_display() {
            let phys_w = (logical_width * scale).round().max(1.0) as i32;
            let phys_h = (logical_height * scale).round().max(1.0) as i32;
            let (target_x, target_y) = compute_initial_position(&window, settings, phys_w, phys_h);
            let _ = window.set_position(PhysicalPosition::new(target_x, target_y));
        }

        // Install Tauri window lifecycle handler (CloseRequested -> hide, Moved -> save X11 pos).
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
                    ctrl_for_ev.close_popover(true);
                    let _ = win_for_ev.hide();
                }
            }
            WindowEvent::Moved(pos) => {
                if is_wayland_display()
                    || !should_persist_window_position(win_for_ev.is_minimized().unwrap_or(false))
                {
                    return;
                }
                if let Some(state) = app_for_ev.try_state::<AppState>() {
                    let _ = state
                        .settings
                        .set_window_position(StoredPosition { x: pos.x, y: pos.y });
                }
            }
            _ => {}
        });

        // Paint first frame before showing so the window never flashes uninitialized pixels.
        controller.redraw();
        let _ = window.show();
        controller.update_input_shape(lw_i32, lh_i32);

        Ok(controller)
    }

    fn update_input_shape(&self, lw: i32, lh: i32) {
        with_main_gtk_host(|host| {
            if host.last_shape_size == (lw, lh) {
                return;
            }
            if host.gtk_window.window().is_some() {
                apply_rounded_input_shape(
                    host.gtk_window.upcast_ref::<gtk::Window>(),
                    0,
                    0,
                    lw,
                    lh,
                    OVERLAY_CORNER_RADIUS,
                );
                host.last_shape_size = (lw, lh);
            }
        });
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
            logical_width,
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
                guard.logical_width,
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
        let pixmap = match size {
            OverlaySize::Small => {
                let model = build_small_overlay(&usage, &pace, &ui_ctx, clock, language);
                painter.render_small(&model, &interaction, scale_f32, &mut hit_map)
            }
            OverlaySize::Middle => {
                let model = build_middle_overlay(&usage, &pace, &ui_ctx, clock, language);
                painter.render_middle(&model, &interaction, scale_f32, &mut hit_map)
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
                painter.render_large(
                    &model,
                    logical_height,
                    &interaction,
                    scale_f32,
                    &mut hit_map,
                )
            }
        };

        with_main_gtk_host(|host| {
            let _ = host.presenter.present(pixmap, scale, group_alpha);
        });
        drop(painter);

        self.update_input_shape(
            logical_width.round().max(1.0) as i32,
            logical_height.round().max(1.0) as i32,
        );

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
            with_main_gtk_host(|host| {
                host.presenter.present_cached_with_alpha(alpha);
            });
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
            self.resize_for_layout(size, anchor_top);
        }
        self.redraw();
    }

    pub fn on_pace_changed(&self, _app: &AppHandle, pace: PaceViewState) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.pace == pace {
                return;
            }
            guard.pace = pace;
        }
        self.redraw();
    }

    pub fn on_size_changed(&self, size: OverlaySize) {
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
        self.close_popover(true);
        if let Ok(mut guard) = self.state.lock() {
            guard.saved_display_providers = saved;
            guard.interaction.peek_window_id = None;
        }
        self.redraw();
    }

    pub fn on_language_changed(&self, _app: &AppHandle, language: Language) {
        if let Ok(mut guard) = self.state.lock() {
            guard.language = language;
        }
        self.redraw();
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
        let layer_shell_active =
            with_main_gtk_host(|host| host.layer_shell_active).unwrap_or(false);
        if !layer_shell_active && !is_wayland_display() {
            if let Ok(sz) = self.window.outer_size() {
                if sz.width > 0 && sz.height > 0 {
                    let (x, y) = compute_initial_position(
                        &self.window,
                        settings,
                        sz.width as i32,
                        sz.height as i32,
                    );
                    let _ = self.window.set_position(PhysicalPosition::new(x, y));
                }
            }
        }
        let _ = self.window.set_focus();
        self.redraw();
    }

    pub fn hide(&self) {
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
        if clear_peek {
            let cleared = self
                .state
                .lock()
                .ok()
                .and_then(|mut g| g.interaction.peek_window_id.take())
                .is_some();
            if cleared {
                self.redraw();
            }
        }
    }

    fn resize_for_layout(&self, size: OverlaySize, anchor_top: bool) {
        let monitor = self.window.current_monitor().ok().flatten();
        let gtk_scale =
            with_main_gtk_host(|h| f64::from(h.presenter.widget().scale_factor().max(1)))
                .unwrap_or(1.0);
        let scale = monitor
            .as_ref()
            .map(|m| m.scale_factor())
            .unwrap_or(gtk_scale)
            .max(1.0);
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
        let lw_i32 = lw.round().max(1.0) as i32;
        let lh_i32 = lh.round().max(1.0) as i32;
        let new_w = (lw * scale).round().max(1.0) as u32;
        let new_h = (lh * scale).round().max(1.0) as u32;

        let layer_shell_active = with_main_gtk_host(|host| {
            host.presenter.widget().set_size_request(lw_i32, lh_i32);
            host.gtk_window.set_size_request(lw_i32, lh_i32);
            host.gtk_window.resize(lw_i32, lh_i32);
            host.last_shape_size = (0, 0);
            host.layer_shell_active
        })
        .unwrap_or(false);
        let _ = self.window.set_size(LogicalSize::new(lw, lh));

        if !layer_shell_active && !is_wayland_display() {
            if let (Some(monitor), Some(old_pos), Some(old_size)) = (monitor, old_pos, old_size) {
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
                let _ = self.window.set_position(adjusted);
            }
        }
        self.update_input_shape(lw_i32, lh_i32);
    }

    fn scroll_by(&self, delta_y: f32) {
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
            self.redraw();
        }
    }

    fn handle_input_event(&self, app: &AppHandle, event: WindowInputEvent) -> InputDispatchOutcome {
        match event {
            WindowInputEvent::Hover { x, y } => {
                let (changed, cursor) = {
                    let mut guard = self.state.lock().unwrap();
                    let scale = guard.scale.max(1.0) as f32;
                    let lx = x as f32 / scale;
                    let ly = y as f32 / scale;
                    let hit = guard.hit_map.hit_control(lx, ly);
                    let next_ctrl = hit.map(|h| h.id.clone());
                    let cursor = hit.map(|h| h.cursor).unwrap_or(CursorKind::Arrow);
                    let changed = !guard.interaction.card_hovered
                        || guard.interaction.hovered_control != next_ctrl;
                    guard.interaction.card_hovered = true;
                    guard.interaction.hovered_control = next_ctrl;
                    (changed, cursor)
                };
                if changed {
                    self.redraw();
                }
                InputDispatchOutcome {
                    cursor,
                    begin_drag: false,
                }
            }
            WindowInputEvent::Leave => {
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
                InputDispatchOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
            WindowInputEvent::LeftDown { x, y } => {
                let (hit_ctrl, cursor, clear_peek) = {
                    let mut guard = self.state.lock().unwrap();
                    let scale = guard.scale.max(1.0) as f32;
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
                    InputDispatchOutcome {
                        cursor,
                        begin_drag: false,
                    }
                } else {
                    if clear_peek {
                        self.redraw();
                    }
                    let layer_shell_active =
                        with_main_gtk_host(|h| h.layer_shell_active).unwrap_or(false);
                    InputDispatchOutcome {
                        cursor,
                        begin_drag: !layer_shell_active,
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
                InputDispatchOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
            WindowInputEvent::RightUp { .. } => {
                self.close_popover(true);
                if let Some(menus) = app.try_state::<OverlayMenus>() {
                    let _ = self.window.popup_menu(&menus.context);
                }
                InputDispatchOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
            WindowInputEvent::Wheel { delta } => {
                let step = -(f32::from(delta) / 120.0) * 36.0;
                self.scroll_by(step);
                InputDispatchOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
            WindowInputEvent::Key(key) => {
                match key {
                    KeyEvent::Tab { shift } => {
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
                        self.close_popover(true);
                        if let Some(menus) = app.try_state::<OverlayMenus>() {
                            let _ = self.window.popup_menu(&menus.context);
                        }
                    }
                    KeyEvent::Escape => {
                        let changed = {
                            let mut guard = self.state.lock().unwrap();
                            let a = guard.interaction.peek_window_id.take().is_some();
                            let b = guard.interaction.focused_control.take().is_some();
                            a || b
                        };
                        if changed {
                            self.redraw();
                        }
                    }
                    KeyEvent::Up => self.scroll_by(-36.0),
                    KeyEvent::Down => self.scroll_by(36.0),
                    KeyEvent::PageUp => self.scroll_by(-180.0),
                    KeyEvent::PageDown => self.scroll_by(180.0),
                }
                InputDispatchOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
            WindowInputEvent::DragEnded { .. } | WindowInputEvent::DpiChanged { .. } => {
                InputDispatchOutcome {
                    cursor: CursorKind::Arrow,
                    begin_drag: false,
                }
            }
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
                let mut state = self.state.lock().unwrap();
                let current =
                    state.interaction.peek_window_id.as_deref() == Some(window_id.as_str());
                state.interaction.peek_window_id = (!current).then_some(window_id);
                drop(state);
                self.redraw();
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
                with_main_gtk_host(|host| {
                    pick_cli_file_async(&host.gtk_window, &title, move |path| {
                        apply_selected_cli_path(app_clone, provider, path);
                    });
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
            ControlId::PopoverLegend | ControlId::PopoverWeeklyPlan => {}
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
