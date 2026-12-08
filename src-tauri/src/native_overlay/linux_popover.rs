//! Linux native lane popover window (`gtk::Window` without WebKitGTK).
//!
//! Lazily created on first open (matching Windows & WebView policy).
//! - On Wayland: `gtk::Window(Popup)` with `set_transient_for(&main)` and
//!   `gdk_window_move_to_rect(FLIP_Y | SLIDE_X)` (`xdg_popup`), automatic outside-click
//!   dismiss via compositor `popup_done` (`unmap`).
//! - On X11: `gtk::Window(Toplevel)` with `set_transient_for(&main)`, exact `lane_popover_position`
//!   + `popover_outer_rect` screen placement, and `LightDismiss` 100ms debounce.
//!
//! Shadow margins are click-through via `input_shape_combine_region` on both X11 and Wayland,
//! and the Cairo surface is released immediately when closed.

#![cfg(target_os = "linux")]

use crate::lane_popover::{lane_popover_position, lane_popover_size, LaneAnchor, PopoverSide};
use crate::native_overlay::a11y::build_popover_a11y_tree;
use crate::native_overlay::gtk_presenter::{
    apply_rounded_input_shape, configure_transparent_gtk_window, connect_drawing_area_events,
    is_wayland_display, CairoPresenter, InputDispatchOutcome,
};
use crate::native_overlay::layout::{
    ControlId, CursorKind, KeyEvent, OverlayHitMap, WindowInputEvent,
};
use crate::native_overlay::linux_a11y::LinuxWindowA11y;
use crate::native_overlay::painter::{
    popover_shadow_insets_px, OverlayPainter, PopoverInteraction, POPOVER_SHADOW_BOTTOM,
    POPOVER_SHADOW_LEFT, POPOVER_SHADOW_RIGHT, POPOVER_SHADOW_TOP,
};
use crate::native_overlay::popover::{popover_outer_rect, PopoverState, DISMISS_DEBOUNCE};
use crate::native_overlay::NativeOverlayController;
use crate::overlay_model::LaneDrawerModel;
use accesskit::Action;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize};

const POPOVER_CARD_RADIUS: i32 = 14;

struct PopoverGtkHost {
    window: gtk::Window,
    presenter: CairoPresenter,
    a11y: Option<LinuxWindowA11y>,
    last_card_h: i32,
}

thread_local! {
    static POPOVER_GTK_HOST: RefCell<Option<PopoverGtkHost>> = const { RefCell::new(None) };
    static POPOVER_REPOSITIONING: Cell<bool> = const { Cell::new(false) };
}

fn with_popover_gtk<R>(f: impl FnOnce(&mut PopoverGtkHost) -> R) -> Option<R> {
    POPOVER_GTK_HOST.with(|cell| {
        let mut borrow = cell.borrow_mut();
        borrow.as_mut().map(f)
    })
}

#[derive(Default)]
pub struct LinuxNativeLanePopover {
    state: Mutex<PopoverState>,
}

impl LinuxNativeLanePopover {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open_window_id(&self) -> Option<String> {
        self.state.lock().ok()?.open_window_id.clone()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_or_update(
        &self,
        app: &AppHandle,
        parent: &gtk::ApplicationWindow,
        overlay_pos: Option<PhysicalPosition<i32>>,
        scale: f64,
        anchor: LaneAnchor,
        work_area: Option<(PhysicalPosition<i32>, PhysicalSize<u32>)>,
        drawer: LaneDrawerModel,
        painter: &Mutex<OverlayPainter>,
    ) -> Result<(), String> {
        let prev_open = self.open_window_id();
        let switched = prev_open.as_deref() != Some(drawer.window_id.as_str());
        let interaction = self
            .state
            .lock()
            .unwrap()
            .apply_show_or_update(drawer.clone(), scale);

        let outer_w_log =
            (344.0 + f64::from(POPOVER_SHADOW_LEFT + POPOVER_SHADOW_RIGHT)).round() as i32;
        let outer_h_log =
            (drawer.height + f64::from(POPOVER_SHADOW_TOP + POPOVER_SHADOW_BOTTOM)).round() as i32;
        let card_h_log = drawer.height.round() as i32;
        let pad_l_log = POPOVER_SHADOW_LEFT.round() as i32;
        let pad_t_log = POPOVER_SHADOW_TOP.round() as i32;

        self.ensure_window(app, parent, &drawer, outer_w_log, outer_h_log);

        // Paint frame & update ATK tree before showing so no empty frame ever appears.
        self.paint_and_present(&drawer, &interaction, scale, painter);

        let wayland = is_wayland_display();
        // Extract GTK handles BEFORE dropping the RefCell borrow because GTK `hide()`/`show()`/
        // `resize()` can synchronously emit signals (`unmap`, `focus`) that re-enter `POPOVER_GTK_HOST`.
        let host_info = with_popover_gtk(|host| {
            let was_visible = host.window.is_visible();
            let size_changed = host.last_card_h != card_h_log;
            host.last_card_h = card_h_log;
            host.presenter
                .widget()
                .set_size_request(outer_w_log, outer_h_log);
            (host.window.clone(), was_visible, size_changed)
        });

        if let Some((win, was_visible, size_changed)) = host_info {
            win.set_size_request(outer_w_log, outer_h_log);
            win.resize(outer_w_log, outer_h_log);

            if wayland {
                if !was_visible || switched || size_changed {
                    POPOVER_REPOSITIONING.with(|f| f.set(true));
                    if was_visible {
                        win.hide();
                    }
                    win.realize();
                    apply_rounded_input_shape(
                        &win,
                        pad_l_log,
                        pad_t_log,
                        344,
                        card_h_log,
                        POPOVER_CARD_RADIUS,
                    );
                    if let Some(gdk_win) = win.window() {
                        // Anchor rect in logical coords relative to main overlay window.
                        // Card horizontal inset is +8px; outer bitmap starts at 8 - pad_l.
                        let anchor_rect = gdk::Rectangle::new(
                            8 - pad_l_log,
                            (anchor.top - 6.0).round() as i32,
                            344,
                            ((anchor.bottom - anchor.top) + 12.0).round().max(1.0) as i32,
                        );
                        gdk_win.move_to_rect(
                            &anchor_rect,
                            gdk::Gravity::SouthWest,
                            gdk::Gravity::NorthWest,
                            gdk::AnchorHints::FLIP_Y | gdk::AnchorHints::SLIDE_X,
                            0,
                            -pad_t_log,
                        );
                    }
                    win.show();
                    POPOVER_REPOSITIONING.with(|f| f.set(false));
                }
            } else {
                if let (Some(ov_pos), Some((work_pos, work_size))) = (overlay_pos, work_area) {
                    let card_size = lane_popover_size(scale, drawer.height);
                    let (card_pos, _) = lane_popover_position(
                        ov_pos, scale, anchor, card_size, work_pos, work_size,
                    );
                    let (win_x, win_y, _, _, _) = popover_outer_rect(card_pos, card_size, scale);
                    let lx = (f64::from(win_x) / scale.max(1.0)).round() as i32;
                    let ly = (f64::from(win_y) / scale.max(1.0)).round() as i32;
                    win.move_(lx, ly);
                }
                if !was_visible {
                    win.show();
                    win.present();
                }
                apply_rounded_input_shape(
                    &win,
                    pad_l_log,
                    pad_t_log,
                    344,
                    card_h_log,
                    POPOVER_CARD_RADIUS,
                );
            }
        }

        Ok(())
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
        with_popover_gtk(|host| {
            let _ = host.presenter.present(&pixmap, scale, 255);
            if let Some(ref mut a11y) = host.a11y {
                a11y.update(a11y_snap, scale);
            }
        });
    }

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

        let win_to_hide = with_popover_gtk(|host| {
            host.presenter.release_surface();
            if let Some(ref mut a11y) = host.a11y {
                a11y.clear();
            }
            host.window.clone()
        });
        if let Some(win) = win_to_hide {
            POPOVER_REPOSITIONING.with(|f| f.set(true));
            win.hide();
            POPOVER_REPOSITIONING.with(|f| f.set(false));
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
        parent: &gtk::ApplicationWindow,
        drawer: &LaneDrawerModel,
        outer_w_log: i32,
        outer_h_log: i32,
    ) {
        let already = POPOVER_GTK_HOST.with(|c| c.borrow().is_some());
        if already {
            return;
        }

        let wayland = is_wayland_display();
        let win_type = if wayland {
            gtk::WindowType::Popup
        } else {
            gtk::WindowType::Toplevel
        };
        let win = gtk::Window::new(win_type);
        win.set_title(&drawer.aria_label);
        win.set_decorated(false);
        win.set_resizable(false);
        win.set_skip_taskbar_hint(true);
        win.set_skip_pager_hint(true);
        win.set_keep_above(true);
        win.set_transient_for(Some(parent));
        if wayland {
            win.set_type_hint(gdk::WindowTypeHint::PopupMenu);
        } else {
            win.set_type_hint(gdk::WindowTypeHint::Dialog);
        }
        configure_transparent_gtk_window(&win);

        let presenter = CairoPresenter::new();
        let drawing_area = presenter.widget().clone();
        drawing_area.set_size_request(outer_w_log, outer_h_log);
        win.add(&drawing_area);
        drawing_area.show();

        let app_for_a11y = app.clone();
        let a11y = LinuxWindowA11y::attach(
            &drawing_area,
            &drawer.aria_label,
            Arc::new(move |action, ctrl_id| {
                let app_inner = app_for_a11y.clone();
                let _ = app_for_a11y.run_on_main_thread(move || {
                    if let Some(ctrl) = app_inner.try_state::<Arc<NativeOverlayController>>() {
                        ctrl.handle_popover_a11y_action(&app_inner, action, ctrl_id);
                    }
                });
            }),
        );

        let app_for_input = app.clone();
        let app_for_scale = app.clone();
        connect_drawing_area_events(
            &drawing_area,
            win.clone(),
            move |ev| {
                let cursor =
                    if let Some(ctrl) = app_for_input.try_state::<Arc<NativeOverlayController>>() {
                        ctrl.handle_popover_input(&app_for_input, ev)
                    } else {
                        CursorKind::Arrow
                    };
                InputDispatchOutcome {
                    cursor,
                    begin_drag: false,
                }
            },
            move |new_scale| {
                if let Some(ctrl) = app_for_scale.try_state::<Arc<NativeOverlayController>>() {
                    ctrl.on_popover_scale_changed(new_scale);
                }
            },
        );

        // X11 focus-based light dismiss + Wayland compositor popup_done unmap sync.
        if wayland {
            let app_for_unmap = app.clone();
            win.connect_unmap(move |_| {
                let is_repositioning = POPOVER_REPOSITIONING.with(Cell::get);
                if !is_repositioning {
                    let app_inner = app_for_unmap.clone();
                    let _ = app_for_unmap.run_on_main_thread(move || {
                        if let Some(ctrl) = app_inner.try_state::<Arc<NativeOverlayController>>() {
                            ctrl.close_popover(true);
                        }
                    });
                }
            });
        } else {
            let app_for_in = app.clone();
            win.connect_focus_in_event(move |_, _| {
                if let Some(ctrl) = app_for_in.try_state::<Arc<NativeOverlayController>>() {
                    ctrl.on_popover_focus_changed(&app_for_in, PopoverSide::Popover, true);
                }
                glib::Propagation::Proceed
            });
            let app_for_out = app.clone();
            win.connect_focus_out_event(move |_, _| {
                if let Some(ctrl) = app_for_out.try_state::<Arc<NativeOverlayController>>() {
                    ctrl.on_popover_focus_changed(&app_for_out, PopoverSide::Popover, false);
                }
                glib::Propagation::Proceed
            });
        }

        let app_for_del = app.clone();
        win.connect_delete_event(move |_, _| {
            if let Some(ctrl) = app_for_del.try_state::<Arc<NativeOverlayController>>() {
                ctrl.close_popover(true);
            }
            glib::Propagation::Stop
        });

        POPOVER_GTK_HOST.with(|cell| {
            *cell.borrow_mut() = Some(PopoverGtkHost {
                window: win,
                presenter,
                a11y,
                last_card_h: 0,
            });
        });
    }

    pub fn on_scale_changed(&self, new_scale: f64, painter: &Mutex<OverlayPainter>) {
        let new_scale = new_scale.max(1.0);
        let changed = {
            let mut st = self.state.lock().unwrap();
            if st.open_window_id.is_none() || (st.scale - new_scale).abs() < 1e-3 {
                false
            } else {
                st.scale = new_scale;
                true
            }
        };
        if changed {
            if let Ok(mut p) = painter.lock() {
                p.clear_glyph_cache();
            }
            self.repaint_current(painter);
        }
    }

    pub fn handle_input(
        &self,
        app: &AppHandle,
        event: WindowInputEvent,
        painter: &Mutex<OverlayPainter>,
    ) -> (CursorKind, bool) {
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
                self.close();
                crate::show_settings_window(app, Some("weekly-plan".to_string()));
                true
            }
            _ => false,
        }
    }
}
