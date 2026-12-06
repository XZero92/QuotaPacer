//! Windows native overlay controller (`tauri::Window` without WebView2).
//!
//! Owns the webview-less main overlay window, its Win32 `LayeredPresenter`, `OverlayPainter`,
//! `OverlayHitMap`, and `WindowA11y`. All Win32 and Tauri window calls execute on the main UI
//! thread and never hold locks across synchronous Win32 window calls.

#![cfg(windows)]

pub mod a11y;
pub mod layout;
pub mod painter;
pub mod win_layered;

use crate::overlay_model::{build_middle_overlay, ClockContext, ProviderUiContext};
use crate::pace::PaceViewState;
use crate::settings::{Language, OverlaySize, SettingsStore, StoredPosition};
use crate::usage::{ProviderId, UsageViewState};
use crate::{
    anchored_position, overlay_dimensions, should_hide_main_window, should_persist_window_position,
    top_anchored_position, AppState, OverlayMenus,
};
use a11y::WindowA11y;
use layout::{ControlId, OverlayHitMap};
use painter::{OverlayPainter, PaintInteraction};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tauri::{
    AppHandle, LogicalPosition, Manager, Monitor, PhysicalPosition, PhysicalSize, Window,
    WindowEvent,
};
use win_layered::{
    configure_layered_styles, get_window_rect, install_input_subclass, set_window_pos_rect,
    CursorKind, KeyEvent, LayeredPresenter, WindowInputEvent, HIDE_FROM_ALT_TAB, MAIN_SUBCLASS_UID,
};

struct OverlayRenderState {
    usage: UsageViewState,
    pace: PaceViewState,
    size: OverlaySize,
    saved_display_providers: Vec<ProviderId>,
    language: Language,
    opacity_pct: u8,
    logical_width: f64,
    logical_height: f64,
    scale: f64,
    ui_ctx: HashMap<ProviderId, ProviderUiContext>,
    interaction: PaintInteraction,
    hit_map: OverlayHitMap,
}

pub struct NativeOverlayController {
    window: Window,
    hwnd: isize,
    state: Mutex<OverlayRenderState>,
    painter: Mutex<OverlayPainter>,
    presenter: Mutex<LayeredPresenter>,
    #[allow(dead_code)]
    a11y: Mutex<Option<WindowA11y>>,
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
        let a11y_adapter = WindowA11y::attach(
            hwnd,
            "QuotaPacer",
            f64::from(phys_w),
            f64::from(phys_h),
            Arc::new(|_req| {}),
        );

        let resource_dir = app.path().resource_dir().ok();
        let painter = OverlayPainter::new(resource_dir.as_deref());
        let presenter = LayeredPresenter::new(hwnd);

        let controller = Arc::new(Self {
            window: window.clone(),
            hwnd,
            state: Mutex::new(OverlayRenderState {
                usage: initial_usage,
                pace: initial_pace,
                size,
                saved_display_providers,
                language,
                opacity_pct,
                logical_width,
                logical_height,
                scale,
                ui_ctx: HashMap::new(),
                interaction: PaintInteraction::default(),
                hit_map: OverlayHitMap::default(),
            }),
            painter: Mutex::new(painter),
            presenter: Mutex::new(presenter),
            a11y: Mutex::new(Some(a11y_adapter)),
        });

        // Position and size before show.
        let (target_x, target_y) = compute_initial_position(&window, settings, phys_w, phys_h);
        set_window_pos_rect(hwnd, target_x, target_y, phys_w, phys_h);

        // Install Tauri window lifecycle handler (CloseRequested -> hide).
        let app_for_ev = app.clone();
        let win_for_ev = window.clone();
        window.on_window_event(move |event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                let should_exit = app_for_ev
                    .try_state::<AppState>()
                    .map(|s| s.exiting.load(Ordering::SeqCst))
                    .unwrap_or(false);
                if !should_exit {
                    api.prevent_close();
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
        let (size, usage, pace, language, ui_ctx, interaction, scale, opacity_pct) = {
            let guard = self.state.lock().unwrap();
            (
                guard.size,
                guard.usage.clone(),
                guard.pace.clone(),
                guard.language,
                guard.ui_ctx.clone(),
                guard.interaction.clone(),
                guard.scale as f32,
                guard.opacity_pct,
            )
        };

        let clock = ClockContext::local_now();
        let mut hit_map = OverlayHitMap::default();
        let group_alpha = opacity_to_alpha(opacity_pct);

        let mut painter = self.painter.lock().unwrap();
        let pixmap = match size {
            // M1 implements full Middle mode; M2 adds Small & Large rendering.
            OverlaySize::Middle | OverlaySize::Small | OverlaySize::Large => {
                let model = build_middle_overlay(&usage, &pace, &ui_ctx, clock, language);
                painter.render_middle(&model, &interaction, scale, &mut hit_map)
            }
        };
        let _ = self.presenter.lock().unwrap().present(pixmap, group_alpha);
        drop(painter);

        if let Ok(mut guard) = self.state.lock() {
            guard.hit_map = hit_map;
        }
    }

    pub fn apply_opacity_fast(&self, opacity_pct: u8) {
        if let Ok(mut guard) = self.state.lock() {
            guard.opacity_pct = opacity_pct;
        }
        let alpha = opacity_to_alpha(opacity_pct);
        let _ = self
            .presenter
            .lock()
            .unwrap()
            .present_cached_with_alpha(alpha);
    }

    pub fn on_usage_changed(&self, app: &AppHandle, usage: UsageViewState) {
        let anchor_top = app
            .try_state::<AppState>()
            .map(|s| s.top_anchor_active())
            .unwrap_or(false);
        let (size, layout_changed) = {
            let mut guard = self.state.lock().unwrap();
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

    pub fn on_pace_changed(&self, pace: PaceViewState) {
        if let Ok(mut guard) = self.state.lock() {
            guard.pace = pace;
        }
        self.redraw();
    }

    pub fn on_size_changed(&self, size: OverlaySize) {
        if let Ok(mut guard) = self.state.lock() {
            guard.size = size;
            guard.interaction.scroll_y = 0.0;
            guard.interaction.focused_control = None;
            guard.interaction.hovered_control = None;
        }
        self.resize_for_layout(size, false);
        self.redraw();
    }

    pub fn on_display_providers_changed(&self, saved: Vec<ProviderId>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.saved_display_providers = saved;
        }
        self.redraw();
    }

    pub fn on_language_changed(&self, language: Language) {
        if let Ok(mut guard) = self.state.lock() {
            guard.language = language;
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
            // M1 renders Middle model while Small/Large are built in M2.
            let (w, h) = match size {
                OverlaySize::Middle => (w, h),
                _ => (
                    guard.usage.layout.middle.width,
                    guard.usage.layout.middle.height,
                ),
            };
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

    fn handle_input_event(&self, app: &AppHandle, event: WindowInputEvent) -> CursorKind {
        match event {
            WindowInputEvent::Hover { x, y } => {
                let (changed, cursor) = {
                    let mut guard = self.state.lock().unwrap();
                    let scale = guard.scale as f32;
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
                cursor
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
                CursorKind::Arrow
            }
            WindowInputEvent::LeftDown { x, y } => {
                let (hit_ctrl, cursor) = {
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
                        }
                        (hit, cur)
                    } else {
                        guard.interaction.pressed_control = None;
                        (None, CursorKind::Arrow)
                    }
                };
                if let Some((id, enabled, _, rect)) = hit_ctrl {
                    self.redraw();
                    if enabled {
                        self.activate_control(app, id, Some(rect));
                    }
                } else {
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
                if let Some(menus) = app.try_state::<OverlayMenus>() {
                    let _ = self.window.popup_menu(&menus.context);
                }
                CursorKind::Arrow
            }
            WindowInputEvent::Wheel { .. } => CursorKind::Arrow,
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
                                guard.hit_map.control_rect(&id).map(|rect| (id, rect))
                            })
                        };
                        if let Some((id, rect)) = focused {
                            self.activate_control(app, id, Some(rect));
                        }
                    }
                    KeyEvent::ContextMenu => {
                        if let Some(menus) = app.try_state::<OverlayMenus>() {
                            let _ = self.window.popup_menu(&menus.context);
                        }
                    }
                    KeyEvent::Escape => {}
                    _ => {}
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

    fn activate_control(&self, app: &AppHandle, id: ControlId, rect: Option<layout::LogicalRect>) {
        match id {
            ControlId::MoreMenu => {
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
                crate::show_settings_window(app, None);
            }
            ControlId::CliChoose(provider) => {
                crate::show_settings_window(app, Some(format!("provider-{}", provider.as_str())));
            }
            ControlId::ConsentGrant(provider) => {
                if let Some(state) = app.try_state::<AppState>() {
                    let _ = state.settings.set_provider_oauth_consent(provider, true);
                    state.usage.config_changed(provider);
                }
            }
            _ => {}
        }
    }
}

pub fn extract_hwnd(window: &Window) -> Result<isize, String> {
    let handle = window.window_handle().map_err(|e| e.to_string())?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Ok(h.hwnd.get()),
        _ => Err("expected Win32 HWND".to_string()),
    }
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
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let app_clone = app.clone();
    let _ = app.run_on_main_thread(move || ctrl.on_usage_changed(&app_clone, usage));
}

pub fn notify_pace_changed(app: &AppHandle, pace: PaceViewState) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let _ = app.run_on_main_thread(move || ctrl.on_pace_changed(pace));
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
    let _ = app.run_on_main_thread(move || ctrl.on_language_changed(language));
}

pub fn notify_appearance_opacity(app: &AppHandle, opacity_pct: u8) {
    let Some(ctrl) = app.try_state::<Arc<NativeOverlayController>>() else {
        return;
    };
    let ctrl = Arc::clone(&ctrl);
    let _ = app.run_on_main_thread(move || ctrl.apply_opacity_fast(opacity_pct));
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
