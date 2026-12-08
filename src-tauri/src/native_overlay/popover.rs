//! Shared native lane popover state machine and geometry, plus the Windows layered host.
//!
//! Draws `LaneDrawer` at exact width `344px` and fixed heights (`174 / 226 / 270 / 322`) over
//! the Large overlay's lane column using `lane_popover_position` / `lane_popover_size` and
//! `LightDismiss` from `crate::lane_popover`.

#![cfg(any(windows, target_os = "linux"))]
#![cfg_attr(not(windows), allow(dead_code))]

use crate::lane_popover::LightDismiss;
#[cfg(windows)]
use crate::lane_popover::{
    lane_popover_position, lane_popover_size, LaneAnchor, PopoverSide, LANE_POPOVER_LABEL,
};
#[cfg(windows)]
use crate::native_overlay::a11y::{build_popover_a11y_tree, WindowA11y};
use crate::native_overlay::layout::{ControlId, OverlayHitMap};
use crate::native_overlay::painter::{popover_shadow_insets_px, FocusRing, PopoverInteraction};
#[cfg(windows)]
use crate::native_overlay::painter::{
    OverlayPainter, POPOVER_SHADOW_BOTTOM, POPOVER_SHADOW_LEFT, POPOVER_SHADOW_RIGHT,
    POPOVER_SHADOW_TOP,
};
#[cfg(windows)]
use crate::native_overlay::win_layered::{
    configure_layered_styles, extract_hwnd, install_input_subclass_with_insets, pack_hit_insets,
    set_cloaked, set_window_owner, set_window_topmost_rect, CursorKind, KeyEvent, LayeredPresenter,
    WindowInputEvent, POPOVER_SUBCLASS_UID,
};
#[cfg(windows)]
use crate::native_overlay::NativeOverlayController;
use crate::overlay_model::LaneDrawerModel;
#[cfg(windows)]
use accesskit::Action;
#[cfg(windows)]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(windows)]
use tauri::{AppHandle, Manager, Window, WindowEvent};
use tauri::{PhysicalPosition, PhysicalSize};

pub(crate) const DISMISS_DEBOUNCE: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(crate) struct PopoverState {
    pub(crate) open_window_id: Option<String>,
    pub(crate) legend_hovered: bool,
    pub(crate) legend_pinned: bool,
    pub(crate) hovered_control: Option<ControlId>,
    pub(crate) focused_control: Option<ControlId>,
    pub(crate) focus_ring: FocusRing,
    pub(crate) hit_map: OverlayHitMap,
    pub(crate) scale: f64,
    pub(crate) dismiss: LightDismiss,
    pub(crate) latest_model: Option<LaneDrawerModel>,
}

impl PopoverState {
    pub(crate) fn legend_open(&self) -> bool {
        self.legend_hovered || self.legend_pinned
    }

    pub(crate) fn interaction(&self) -> PopoverInteraction {
        PopoverInteraction {
            hovered_control: self.hovered_control.clone(),
            focused_control: self.focused_control.clone(),
            focus_ring: self.focus_ring,
            legend_open: self.legend_open(),
        }
    }

    /// Records a pointer press (no focus ring). Returns whether the painted ring changed.
    pub(crate) fn pointer_input(&mut self) -> bool {
        self.focus_ring.pointer_input() && self.focused_control.is_some()
    }

    /// Records keyboard input (focus ring shown). Returns whether the painted ring changed.
    pub(crate) fn keyboard_input(&mut self) -> bool {
        self.focus_ring.keyboard_input() && self.focused_control.is_some()
    }

    /// Records the popover window gaining or losing OS focus. Returns whether the painted ring
    /// changed.
    pub(crate) fn window_focus_changed(&mut self, focused: bool) -> bool {
        self.focus_ring.window_focus_changed(focused) && self.focused_control.is_some()
    }

    /// Updates state for opening, switching lanes, or refreshing data in place.
    /// Only bumps `dismiss` generation when actually opening or switching lanes so an in-place
    /// data refresh cannot cancel a pending light-dismiss debounce after both windows lose focus.
    pub(crate) fn apply_show_or_update(
        &mut self,
        drawer: LaneDrawerModel,
        scale: f64,
    ) -> PopoverInteraction {
        let was_open = self.open_window_id.is_some();
        let switched = self.open_window_id.as_deref() != Some(drawer.window_id.as_str());
        if switched {
            self.legend_hovered = false;
            self.legend_pinned = false;
            self.hovered_control = None;
            self.focused_control = None;
        }
        self.open_window_id = Some(drawer.window_id.clone());
        self.scale = scale;
        self.latest_model = Some(drawer);
        if !was_open || switched {
            self.dismiss.opened();
        }
        self.interaction()
    }

    /// Explicitly applies a UIA/AT-SPI Expand/Collapse request for the legend bubble without
    /// toggling stale requests when the legend is already in the requested state.
    pub(crate) fn set_legend_open(&mut self, requested_open: bool) -> bool {
        if requested_open == self.legend_open() {
            return false;
        }
        if requested_open {
            self.legend_pinned = true;
            self.focused_control = Some(ControlId::PopoverLegend);
        } else {
            self.legend_pinned = false;
            self.legend_hovered = false;
        }
        true
    }
}

#[cfg(windows)]
struct PopoverWin {
    window: Window,
    hwnd: isize,
    presenter: LayeredPresenter,
    a11y: WindowA11y,
    hit_insets: Arc<AtomicU64>,
}

pub(crate) fn popover_outer_rect(
    card_pos: PhysicalPosition<i32>,
    card_size: PhysicalSize<u32>,
    scale: f64,
) -> (i32, i32, i32, i32, (i32, i32, i32, i32)) {
    let (pad_l, pad_t, pad_r, pad_b) = popover_shadow_insets_px(scale);
    (
        card_pos.x - pad_l,
        card_pos.y - pad_t,
        card_size.width as i32 + pad_l + pad_r,
        card_size.height as i32 + pad_t + pad_b,
        (pad_l, pad_t, pad_r, pad_b),
    )
}

#[cfg(windows)]
#[derive(Default)]
pub struct NativeLanePopover {
    state: Mutex<PopoverState>,
    win: Mutex<Option<PopoverWin>>,
}

#[cfg(windows)]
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
        let card_size = lane_popover_size(scale, drawer.height);
        let (card_pos, _) =
            lane_popover_position(overlay_pos, scale, anchor, card_size, work_pos, work_size);
        let (win_x, win_y, win_w, win_h, (pad_l, pad_t, pad_r, pad_b)) =
            popover_outer_rect(card_pos, card_size, scale);

        let interaction = self
            .state
            .lock()
            .unwrap()
            .apply_show_or_update(drawer.clone(), scale);

        let (pop_window, pop_hwnd, hit_insets) =
            self.ensure_window(app, owner_hwnd, &drawer, scale)?;
        hit_insets.store(
            pack_hit_insets(pad_l, pad_t, pad_r, pad_b),
            Ordering::Relaxed,
        );

        // Position and show OUTSIDE all locks, then reapply WS_EX_LAYERED | WS_EX_TOOLWINDOW
        // and present while cloaked, since tao's show() drops WS_EX_LAYERED.
        let was_visible = pop_window.is_visible().unwrap_or(false);
        set_window_topmost_rect(pop_hwnd, win_x, win_y, win_w, win_h);
        if !was_visible {
            set_cloaked(pop_hwnd, true);
            let _ = pop_window.show();
            configure_layered_styles(pop_hwnd, true, false);
            set_window_topmost_rect(pop_hwnd, win_x, win_y, win_w, win_h);
        }

        self.paint_and_present(&drawer, &interaction, scale, painter);
        if !was_visible {
            set_cloaked(pop_hwnd, false);
        }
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

    pub fn on_window_focus_changed(&self, focused: bool, painter: &Mutex<OverlayPainter>) {
        let changed = self
            .state
            .lock()
            .is_ok_and(|mut st| st.window_focus_changed(focused));
        if changed {
            self.repaint_current(painter);
        }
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
    ) -> Result<(Window, isize, Arc<AtomicU64>), String> {
        {
            let wguard = self.win.lock().unwrap();
            if let Some(ref w) = *wguard {
                return Ok((w.window.clone(), w.hwnd, Arc::clone(&w.hit_insets)));
            }
        }

        let card_size = lane_popover_size(scale, drawer.height);
        let (pad_l, pad_t, pad_r, pad_b) = popover_shadow_insets_px(scale);
        let outer_w_px = card_size.width as i32 + pad_l + pad_r;
        let outer_h_px = card_size.height as i32 + pad_t + pad_b;
        let outer_w_log = 344.0 + f64::from(POPOVER_SHADOW_LEFT + POPOVER_SHADOW_RIGHT);
        let outer_h_log = drawer.height + f64::from(POPOVER_SHADOW_TOP + POPOVER_SHADOW_BOTTOM);
        let hit_insets = Arc::new(AtomicU64::new(pack_hit_insets(pad_l, pad_t, pad_r, pad_b)));

        // Build with visible(false) BEFORE attaching AccessKit (required by accesskit_windows).
        let window = Window::builder(app, LANE_POPOVER_LABEL)
            .title("QuotaPacer")
            .inner_size(outer_w_log, outer_h_log)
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
            f64::from(outer_w_px),
            f64::from(outer_h_px),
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
        install_input_subclass_with_insets(
            hwnd,
            POPOVER_SUBCLASS_UID,
            Some(Arc::clone(&hit_insets)),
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
        let insets_ret = Arc::clone(&hit_insets);
        *self.win.lock().unwrap() = Some(PopoverWin {
            window,
            hwnd,
            presenter,
            a11y,
            hit_insets,
        });
        Ok((cloned, hwnd, insets_ret))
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
                    let scale_f64 = st.scale.max(1.0);
                    let (pad_l, pad_t, _, _) = popover_shadow_insets_px(scale_f64);
                    let scale = scale_f64 as f32;
                    let lx = (x - pad_l) as f32 / scale;
                    let ly = (y - pad_t) as f32 / scale;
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
                let (hit, ring_hidden) = {
                    let mut st = self.state.lock().unwrap();
                    let ring_hidden = st.pointer_input();
                    let scale_f64 = st.scale.max(1.0);
                    let (pad_l, pad_t, _, _) = popover_shadow_insets_px(scale_f64);
                    let scale = scale_f64 as f32;
                    let lx = (x - pad_l) as f32 / scale;
                    let ly = (y - pad_t) as f32 / scale;
                    let hit = st
                        .hit_map
                        .hit_control(lx, ly)
                        .map(|h| (h.id.clone(), h.cursor));
                    (hit, ring_hidden)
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
                    if changed || ring_hidden {
                        self.repaint_current(painter);
                    }
                    (CursorKind::Arrow, false)
                }
            }
            WindowInputEvent::Key(key) => {
                let ring_shown = self.state.lock().unwrap().keyboard_input();
                if ring_shown && !matches!(key, KeyEvent::Tab { .. } | KeyEvent::Escape) {
                    self.repaint_current(painter);
                }
                match key {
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
                        if changed || ring_shown {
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
                }
            }
            WindowInputEvent::DpiChanged { dpi, x, y } => {
                let new_scale = f64::from(dpi) / 96.0;
                let (height_opt, win_opt) = {
                    let mut st = self.state.lock().unwrap();
                    st.scale = new_scale;
                    let h = st.latest_model.as_ref().map(|m| m.height);
                    drop(st);
                    let win_info = self
                        .win
                        .lock()
                        .unwrap()
                        .as_ref()
                        .map(|w| (w.hwnd, Arc::clone(&w.hit_insets)));
                    (h, win_info)
                };
                if let Ok(mut p) = painter.lock() {
                    p.clear_glyph_cache();
                }
                if let (Some(h), Some((hwnd, hit_insets))) = (height_opt, win_opt) {
                    let card_sz = lane_popover_size(new_scale, h);
                    let (pad_l, pad_t, pad_r, pad_b) = popover_shadow_insets_px(new_scale);
                    hit_insets.store(
                        pack_hit_insets(pad_l, pad_t, pad_r, pad_b),
                        Ordering::Relaxed,
                    );
                    set_window_topmost_rect(
                        hwnd,
                        x,
                        y,
                        card_sz.width as i32 + pad_l + pad_r,
                        card_sz.height as i32 + pad_t + pad_b,
                    );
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
                    // Assistive-technology focus is shown like keyboard focus.
                    st.keyboard_input() || c
                };
                if changed {
                    self.repaint_current(painter);
                }
                false
            }
            Action::Click => self.activate_control(app, id, painter),
            Action::Expand if id == ControlId::PopoverLegend => {
                if self.state.lock().unwrap().set_legend_open(true) {
                    self.repaint_current(painter);
                }
                false
            }
            Action::Collapse if id == ControlId::PopoverLegend => {
                if self.state.lock().unwrap().set_legend_open(false) {
                    self.repaint_current(painter);
                }
                false
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lane_popover::PopoverSide;
    use crate::overlay_model::{BasisBlockModel, DrawerFooterModel, StatTileModel, StatTone};

    fn sample_drawer(window_id: &str) -> LaneDrawerModel {
        LaneDrawerModel {
            window_id: window_id.to_string(),
            long: false,
            risk: false,
            aria_label: "Lane details".to_string(),
            height: 174.0,
            stats: [
                StatTileModel {
                    label: "Basis".to_string(),
                    value: "—".to_string(),
                    detail: None,
                    tone: StatTone::Neutral,
                },
                StatTileModel {
                    label: "At reset".to_string(),
                    value: "—".to_string(),
                    detail: None,
                    tone: StatTone::Neutral,
                },
                StatTileModel {
                    label: "Confidence".to_string(),
                    value: "Observing".to_string(),
                    detail: None,
                    tone: StatTone::Muted,
                },
            ],
            allocation: None,
            allocation_pending: None,
            basis: BasisBlockModel {
                basis_key: None,
                basis_value: None,
                confidence: crate::pace::ForecastConfidence::Collecting,
                confidence_label: Some("Observing".to_string()),
                forecast_key: "Forecast".to_string(),
                forecast_rate: "—".to_string(),
                average_key: "Average".to_string(),
                average_rate: "16.0 pp/h".to_string(),
            },
            timeline: None,
            risk_block: None,
            footer: DrawerFooterModel {
                as_of: "As of 4:09 AM".to_string(),
                session_badge: None,
                session_badge_tooltip: None,
                legend_aria_label: "Legend".to_string(),
                legend_lines: vec!["Line 1".to_string()],
                weekly_plan_link: None,
            },
        }
    }

    #[test]
    fn in_place_data_refresh_preserves_pending_light_dismiss_generation() {
        let mut st = PopoverState::default();
        st.apply_show_or_update(sample_drawer("codex:5h"), 1.0);

        // Both windows lose focus -> light dismiss scheduled with `gen`.
        assert_eq!(st.dismiss.focus_changed(PopoverSide::Popover, true), None);
        let gen = st
            .dismiss
            .focus_changed(PopoverSide::Popover, false)
            .expect("scheduled dismiss generation");
        assert!(st.dismiss.should_dismiss(gen));

        // Data refresh for the same lane during the 100ms debounce must NOT invalidate `gen`.
        st.apply_show_or_update(sample_drawer("codex:5h"), 1.0);
        assert!(st.dismiss.should_dismiss(gen));

        // Switching to a different lane IS a new open and cancels the stale dismiss.
        st.apply_show_or_update(sample_drawer("codex:7d"), 1.0);
        assert!(!st.dismiss.should_dismiss(gen));
    }

    #[test]
    fn uia_legend_expand_collapse_sets_explicit_state_without_toggling() {
        let mut st = PopoverState::default();
        assert!(!st.legend_open());
        assert!(!st.set_legend_open(false));

        assert!(st.set_legend_open(true));
        assert!(st.legend_open());
        assert!(st.legend_pinned);
        assert_eq!(st.focused_control, Some(ControlId::PopoverLegend));

        // Stale Expand does not toggle closed.
        assert!(!st.set_legend_open(true));
        assert!(st.legend_open());

        // Collapse clears both pinned and hovered states.
        st.legend_hovered = true;
        assert!(st.set_legend_open(false));
        assert!(!st.legend_open());
        assert!(!st.legend_pinned);
        assert!(!st.legend_hovered);
    }

    #[test]
    fn focus_ring_follows_keyboard_input_and_window_focus_not_clicks() {
        let mut st = PopoverState::default();
        st.apply_show_or_update(sample_drawer("codex:5h"), 1.0);
        st.focused_control = Some(ControlId::PopoverLegend);
        assert!(!st.pointer_input());
        assert!(!st.interaction().focus_ring.visible());

        assert!(st.keyboard_input());
        assert!(st.interaction().focus_ring.visible());
        assert!(st.window_focus_changed(false));
        assert!(!st.interaction().focus_ring.visible());
        assert!(st.window_focus_changed(true));
        assert!(st.pointer_input());
        assert!(!st.interaction().focus_ring.visible());
    }
}
