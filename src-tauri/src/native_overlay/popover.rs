//! Windows native lane popover (`tauri::Window` without WebView2).
//!
//! Draws `LaneDrawer` at exact width `344px` and fixed heights (`174 / 226 / 270 / 322`) over
//! the Large overlay's lane column using `lane_popover_position` / `lane_popover_size` and
//! `LightDismiss` from `crate::lane_popover`.

#![cfg(windows)]

use crate::lane_popover::{
    lane_popover_position, lane_popover_size, LaneAnchor, LightDismiss, PopoverSide,
    LANE_POPOVER_LABEL,
};
use crate::native_overlay::a11y::{build_popover_a11y_tree, WindowA11y};
use crate::native_overlay::layout::{ControlId, OverlayHitMap};
use crate::native_overlay::painter::{OverlayPainter, PopoverInteraction};
use crate::native_overlay::win_layered::{
    configure_layered_styles, extract_hwnd, install_input_subclass, set_window_owner,
    set_window_topmost_rect, CursorKind, KeyEvent, LayeredPresenter, WindowInputEvent,
    POPOVER_SUBCLASS_UID,
};
use crate::native_overlay::NativeOverlayController;
use crate::overlay_model::LaneDrawerModel;
use accesskit::Action;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, Window, WindowEvent};

const DISMISS_DEBOUNCE: Duration = Duration::from_millis(100);

#[derive(Default)]
struct PopoverState {
    open_window_id: Option<String>,
    legend_hovered: bool,
    legend_pinned: bool,
    hovered_control: Option<ControlId>,
    focused_control: Option<ControlId>,
    hit_map: OverlayHitMap,
    scale: f64,
    dismiss: LightDismiss,
    latest_model: Option<LaneDrawerModel>,
}

impl PopoverState {
    fn legend_open(&self) -> bool {
        self.legend_hovered || self.legend_pinned
    }

    fn interaction(&self) -> PopoverInteraction {
        PopoverInteraction {
            hovered_control: self.hovered_control.clone(),
            focused_control: self.focused_control.clone(),
            legend_open: self.legend_open(),
        }
    }
}

struct PopoverWin {
    window: Window,
    hwnd: isize,
    presenter: LayeredPresenter,
    a11y: WindowA11y,
}

#[derive(Default)]
pub struct NativeLanePopover {
    state: Mutex<PopoverState>,
    win: Mutex<Option<PopoverWin>>,
}

impl NativeLanePopover {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open_window_id(&self) -> Option<String> {
        self.state.lock().ok()?.open_window_id.clone()
    }

    /// Opens, switches, or updates the native popover for `drawer` anchored to `anchor`.
    /// Must be called on the main UI thread with NO controller locks held.
    #[allow(clippy::too_many_arguments)]
    pub fn show_or_update(
        &self,
        app: &AppHandle,
        owner_hwnd: isize,
        overlay_pos: PhysicalPosition<i32>,
        scale: f64,
        anchor: LaneAnchor,
        work_pos: PhysicalPosition<i32>,
        work_size: PhysicalSize<u32>,
        drawer: LaneDrawerModel,
        painter: &Mutex<OverlayPainter>,
    ) -> Result<(), String> {
        let size = lane_popover_size(scale, drawer.height);
        let (pos, _) = lane_popover_position(overlay_pos, scale, anchor, size, work_pos, work_size);

        let interaction = {
            let mut st = self.state.lock().unwrap();
            let switched = st.open_window_id.as_deref() != Some(drawer.window_id.as_str());
            if switched {
                st.legend_hovered = false;
                st.legend_pinned = false;
                st.hovered_control = None;
                st.focused_control = None;
            }
            st.open_window_id = Some(drawer.window_id.clone());
            st.scale = scale;
            st.latest_model = Some(drawer.clone());
            st.dismiss.opened();
            st.interaction()
        };

        let (pop_window, pop_hwnd) = self.ensure_window(app, owner_hwnd, &drawer, scale)?;

        // Position and show OUTSIDE all locks, then reapply WS_EX_LAYERED | WS_EX_TOOLWINDOW.
        let was_visible = pop_window.is_visible().unwrap_or(false);
        set_window_topmost_rect(
            pop_hwnd,
            pos.x,
            pos.y,
            size.width as i32,
            size.height as i32,
        );
        if !was_visible {
            let _ = pop_window.show();
            configure_layered_styles(pop_hwnd, true, false);
            set_window_topmost_rect(
                pop_hwnd,
                pos.x,
                pos.y,
                size.width as i32,
                size.height as i32,
            );
        }

        self.paint_and_present(&drawer, &interaction, scale, painter);
        Ok(())
    }

    /// Repaints the currently open popover (e.g. hover/legend/focus/data change) without moving it.
    pub fn repaint_current(&self, painter: &Mutex<OverlayPainter>) {
        let (drawer, interaction, scale) = {
            let st = self.state.lock().unwrap();
            let Some(ref model) = st.latest_model else {
                return;
            };
            (model.clone(), st.interaction(), st.scale.max(1.0))
        };
        self.paint_and_present(&drawer, &interaction, scale, painter);
    }

    fn paint_and_present(
        &self,
        drawer: &LaneDrawerModel,
        interaction: &PopoverInteraction,
        scale: f64,
        painter: &Mutex<OverlayPainter>,
    ) {
        let mut hit_map = OverlayHitMap::default();
        let pixmap = painter.lock().unwrap().render_lane_drawer(
            drawer,
            interaction,
            scale as f32,
            &mut hit_map,
        );
        let a11y_snap = build_popover_a11y_tree(
            drawer,
            &hit_map,
            interaction.legend_open,
            interaction.focused_control.as_ref(),
            scale,
        );

        if let Ok(mut st) = self.state.lock() {
            st.hit_map = hit_map;
        }
        if let Ok(mut wguard) = self.win.lock() {
            if let Some(ref mut w) = *wguard {
                let _ = w.presenter.present(&pixmap, 255);
                w.a11y.update(a11y_snap);
            }
        }
    }

    /// Closes the popover, releases its GDI surface immediately, and returns `true` if it was open.
    pub fn close(&self) -> bool {
        let was_open = {
            let mut st = self.state.lock().unwrap();
            let open = st.open_window_id.take().is_some();
            st.latest_model = None;
            st.legend_hovered = false;
            st.legend_pinned = false;
            st.hovered_control = None;
            st.focused_control = None;
            st.hit_map.clear();
            st.dismiss.closed();
            open
        };

        let window_to_hide = {
            let mut wguard = self.win.lock().unwrap();
            if let Some(ref mut w) = *wguard {
                w.presenter.release_surface();
                Some(w.window.clone())
            } else {
                None
            }
        };
        if let Some(window) = window_to_hide {
            let _ = window.hide();
        }
        was_open
    }

    pub fn on_focus_changed(&self, app: &AppHandle, side: PopoverSide, focused: bool) {
        let pending_gen = {
            let mut st = self.state.lock().unwrap();
            st.dismiss.focus_changed(side, focused)
        };
        let Some(generation) = pending_gen else {
            return;
        };
        let app_clone = app.clone();
        std::thread::Builder::new()
            .name("native-popover-dismiss".to_string())
            .spawn(move || {
                std::thread::sleep(DISMISS_DEBOUNCE);
                let app_for_main = app_clone.clone();
                let _ = app_clone.run_on_main_thread(move || {
                    if let Some(ctrl) = app_for_main.try_state::<Arc<NativeOverlayController>>() {
                        ctrl.dismiss_popover_if_unfocused(generation);
                    }
                });
            })
            .ok();
    }

    pub fn should_dismiss(&self, generation: u64) -> bool {
        self.state
            .lock()
            .map(|st| st.dismiss.should_dismiss(generation))
            .unwrap_or(false)
    }

    fn ensure_window(
        &self,
        app: &AppHandle,
        owner_hwnd: isize,
        drawer: &LaneDrawerModel,
        scale: f64,
    ) -> Result<(Window, isize), String> {
        {
            let wguard = self.win.lock().unwrap();
            if let Some(ref w) = *wguard {
                return Ok((w.window.clone(), w.hwnd));
            }
        }

        let size = lane_popover_size(scale, drawer.height);
        // Build with visible(false) BEFORE attaching AccessKit (required by accesskit_windows).
        let window = Window::builder(app, LANE_POPOVER_LABEL)
            .title("QuotaPacer")
            .inner_size(344.0, drawer.height)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .minimizable(false)
            .resizable(false)
            .shadow(false)
            .visible(false)
            .build()
            .map_err(|e| format!("failed to build native lane popover: {e}"))?;

        let hwnd = extract_hwnd(&window)?;
        set_window_owner(hwnd, owner_hwnd);
        configure_layered_styles(hwnd, true, false);

        let app_for_a11y = app.clone();
        let a11y = WindowA11y::attach(
            hwnd,
            &drawer.aria_label,
            f64::from(size.width),
            f64::from(size.height),
            Arc::new(move |action, ctrl_id| {
                let app_inner = app_for_a11y.clone();
                let _ = app_for_a11y.run_on_main_thread(move || {
                    if let Some(ctrl) = app_inner.try_state::<Arc<NativeOverlayController>>() {
                        ctrl.handle_popover_a11y_action(&app_inner, action, ctrl_id);
                    }
                });
            }),
        );

        let app_for_ev = app.clone();
        window.on_window_event(move |event| match event {
            WindowEvent::Focused(focused) => {
                if let Some(ctrl) = app_for_ev.try_state::<Arc<NativeOverlayController>>() {
                    ctrl.on_popover_focus_changed(&app_for_ev, PopoverSide::Popover, *focused);
                }
            }
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                if let Some(ctrl) = app_for_ev.try_state::<Arc<NativeOverlayController>>() {
                    ctrl.close_popover(true);
                }
            }
            _ => {}
        });

        let app_for_input = app.clone();
        install_input_subclass(
            hwnd,
            POPOVER_SUBCLASS_UID,
            Box::new(move |ev| {
                if let Some(ctrl) = app_for_input.try_state::<Arc<NativeOverlayController>>() {
                    ctrl.handle_popover_input(&app_for_input, ev)
                } else {
                    CursorKind::Arrow
                }
            }),
        )
        .map_err(|e| e.to_string())?;

        let presenter = LayeredPresenter::new(hwnd);
        let cloned = window.clone();
        *self.win.lock().unwrap() = Some(PopoverWin {
            window,
            hwnd,
            presenter,
            a11y,
        });
        Ok((cloned, hwnd))
    }

    pub fn handle_input(
        &self,
        app: &AppHandle,
        event: WindowInputEvent,
        painter: &Mutex<OverlayPainter>,
    ) -> (CursorKind, bool) {
        // Returns (cursor, should_close_and_notify_main)
        match event {
            WindowInputEvent::Hover { x, y } => {
                let (changed, cursor) = {
                    let mut st = self.state.lock().unwrap();
                    let scale = st.scale.max(1.0) as f32;
                    let lx = x as f32 / scale;
                    let ly = y as f32 / scale;
                    let hit = st.hit_map.hit_control(lx, ly);
                    let next_ctrl = hit.map(|h| h.id.clone());
                    let cursor = hit.map(|h| h.cursor).unwrap_or(CursorKind::Arrow);
                    let next_legend_hov = next_ctrl == Some(ControlId::PopoverLegend);
                    let changed =
                        st.hovered_control != next_ctrl || st.legend_hovered != next_legend_hov;
                    st.hovered_control = next_ctrl;
                    st.legend_hovered = next_legend_hov;
                    (changed, cursor)
                };
                if changed {
                    self.repaint_current(painter);
                }
                (cursor, false)
            }
            WindowInputEvent::Leave => {
                let changed = {
                    let mut st = self.state.lock().unwrap();
                    let c = st.hovered_control.is_some() || st.legend_hovered;
                    st.hovered_control = None;
                    st.legend_hovered = false;
                    c
                };
                if changed {
                    self.repaint_current(painter);
                }
                (CursorKind::Arrow, false)
            }
            WindowInputEvent::LeftDown { x, y } => {
                let hit = {
                    let st = self.state.lock().unwrap();
                    let scale = st.scale.max(1.0) as f32;
                    let lx = x as f32 / scale;
                    let ly = y as f32 / scale;
                    st.hit_map
                        .hit_control(lx, ly)
                        .map(|h| (h.id.clone(), h.cursor))
                };
                if let Some((id, cursor)) = hit {
                    let close = self.activate_control(app, id, painter);
                    (cursor, close)
                } else {
                    // Clicking outside the legend closes a pinned legend bubble.
                    let changed = {
                        let mut st = self.state.lock().unwrap();
                        let was = st.legend_pinned;
                        st.legend_pinned = false;
                        was
                    };
                    if changed {
                        self.repaint_current(painter);
                    }
                    (CursorKind::Arrow, false)
                }
            }
            WindowInputEvent::Key(key) => match key {
                KeyEvent::Escape => {
                    let had_pinned = {
                        let mut st = self.state.lock().unwrap();
                        let was = st.legend_pinned;
                        st.legend_pinned = false;
                        was
                    };
                    if had_pinned {
                        self.repaint_current(painter);
                        (CursorKind::Arrow, false)
                    } else {
                        (CursorKind::Arrow, true)
                    }
                }
                KeyEvent::Tab { shift } => {
                    let changed = {
                        let mut st = self.state.lock().unwrap();
                        let next = st.hit_map.next_focus(st.focused_control.as_ref(), shift);
                        let c = st.focused_control != next;
                        st.focused_control = next;
                        c
                    };
                    if changed {
                        self.repaint_current(painter);
                    }
                    (CursorKind::Arrow, false)
                }
                KeyEvent::Enter | KeyEvent::Space => {
                    let focused = self.state.lock().unwrap().focused_control.clone();
                    if let Some(id) = focused {
                        let close = self.activate_control(app, id, painter);
                        (CursorKind::Arrow, close)
                    } else {
                        (CursorKind::Arrow, false)
                    }
                }
                _ => (CursorKind::Arrow, false),
            },
            WindowInputEvent::DpiChanged { dpi, x, y } => {
                let new_scale = f64::from(dpi) / 96.0;
                let (height_opt, hwnd_opt) = {
                    let mut st = self.state.lock().unwrap();
                    st.scale = new_scale;
                    let h = st.latest_model.as_ref().map(|m| m.height);
                    drop(st);
                    let hwnd = self.win.lock().unwrap().as_ref().map(|w| w.hwnd);
                    (h, hwnd)
                };
                if let Ok(mut p) = painter.lock() {
                    p.clear_glyph_cache();
                }
                if let (Some(h), Some(hwnd)) = (height_opt, hwnd_opt) {
                    let sz = lane_popover_size(new_scale, h);
                    set_window_topmost_rect(hwnd, x, y, sz.width as i32, sz.height as i32);
                    self.repaint_current(painter);
                }
                (CursorKind::Arrow, false)
            }
            _ => (CursorKind::Arrow, false),
        }
    }

    pub fn handle_a11y_action(
        &self,
        app: &AppHandle,
        action: Action,
        id: ControlId,
        painter: &Mutex<OverlayPainter>,
    ) -> bool {
        match action {
            Action::Focus => {
                let changed = {
                    let mut st = self.state.lock().unwrap();
                    let c = st.focused_control.as_ref() != Some(&id);
                    st.focused_control = Some(id);
                    c
                };
                if changed {
                    self.repaint_current(painter);
                }
                false
            }
            Action::Click => self.activate_control(app, id, painter),
            _ => false,
        }
    }

    fn activate_control(
        &self,
        app: &AppHandle,
        id: ControlId,
        painter: &Mutex<OverlayPainter>,
    ) -> bool {
        match id {
            ControlId::PopoverLegend => {
                {
                    let mut st = self.state.lock().unwrap();
                    st.legend_pinned = !st.legend_pinned;
                    st.focused_control = Some(ControlId::PopoverLegend);
                }
                self.repaint_current(painter);
                false
            }
            ControlId::PopoverWeeklyPlan => {
                // Close popover first, then open Settings scrolled to weekly-plan.
                self.close();
                crate::show_settings_window(app, Some("weekly-plan".to_string()));
                true
            }
            _ => false,
        }
    }
}
