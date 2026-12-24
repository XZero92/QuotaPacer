//! macOS native lane popover (`SurfacePanel` without WKWebView).
//!
//! Lazily created on first open. The panel is attached to the overlay window only while it is
//! shown, because `addChildWindow:ordered:` puts a hidden child on screen.
//!
//! The panel covers only the card and lets AppKit draw the shadow. The painter's own shadow
//! margin is cropped off, so clicks beside the card reach the window below.

#![cfg(target_os = "macos")]

use crate::lane_popover::{lane_popover_position, lane_popover_size, LaneAnchor, PopoverSide};
use crate::native_overlay::a11y::{build_popover_a11y_tree, ROOT_NODE_ID};
use crate::native_overlay::layout::{
    ControlId, CursorKind, KeyEvent, OverlayHitMap, WindowInputEvent,
};
use crate::native_overlay::mac_surface::{
    set_window_rect, InputOutcome, SurfacePanel, SurfaceView,
};
use crate::native_overlay::painter::{
    popover_shadow_insets_px, OverlayPainter, PopoverInteraction,
};
use crate::native_overlay::popover::{PopoverState, DISMISS_DEBOUNCE};
use crate::native_overlay::NativeOverlayController;
use crate::overlay_model::LaneDrawerModel;
use accesskit::{Action, Affine, Vec2};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSWindow, NSWindowOrderingMode};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize};

const CARD_WIDTH: f64 = 344.0;
/// Outer edge of the card's 1px border, which the painter strokes at radius 8.
const CARD_CORNER_RADIUS: f64 = 8.5;

#[derive(Clone)]
struct PopoverHost {
    panel: Retained<SurfacePanel>,
    view: Retained<SurfaceView>,
}

thread_local! {
    static POPOVER_HOST: RefCell<Option<PopoverHost>> = const { RefCell::new(None) };
}

fn popover_host() -> Option<PopoverHost> {
    POPOVER_HOST.with(|cell| cell.borrow().clone())
}

#[derive(Default)]
pub struct MacNativeLanePopover {
    state: Mutex<PopoverState>,
}

impl MacNativeLanePopover {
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
        parent: &NSWindow,
        overlay_pos: PhysicalPosition<i32>,
        scale: f64,
        anchor: LaneAnchor,
        (work_pos, work_size): (PhysicalPosition<i32>, PhysicalSize<u32>),
        drawer: LaneDrawerModel,
        painter: &Mutex<OverlayPainter>,
    ) -> Result<(), String> {
        let mtm = MainThreadMarker::new().ok_or("AppKit windows belong to the main thread")?;
        let interaction = self
            .state
            .lock()
            .unwrap()
            .apply_show_or_update(drawer.clone(), scale);
        let host = self.ensure_panel(app, &drawer, mtm)?;

        let card_size = lane_popover_size(scale, drawer.height);
        let (card_pos, _) =
            lane_popover_position(overlay_pos, scale, anchor, card_size, work_pos, work_size);
        set_window_rect(
            &host.panel,
            (card_pos.x, card_pos.y),
            (CARD_WIDTH, drawer.height),
            scale,
            mtm,
        );
        // Paint before showing so no empty frame ever appears.
        self.paint_and_present(&drawer, &interaction, scale, painter);
        if !host.panel.isVisible() {
            host.panel.setLevel(parent.level());
            // SAFETY: Both windows are alive, and the panel is not a child of another window.
            unsafe { parent.addChildWindow_ordered(&host.panel, NSWindowOrderingMode::Above) };
            host.panel.orderFrontRegardless();
        }
        // The shadow follows the layer contents, which AppKit does not track by itself.
        host.view.displayIfNeeded();
        host.panel.invalidateShadow();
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
        let mut a11y_snap = build_popover_a11y_tree(
            drawer,
            &hit_map,
            interaction.legend_open,
            interaction.focused_control.as_ref(),
            scale,
        );

        if let Ok(mut st) = self.state.lock() {
            st.hit_map = hit_map;
        }
        let Some(host) = popover_host() else {
            return;
        };
        let (pad_left, pad_top, _, _) = popover_shadow_insets_px(scale);
        let card = lane_popover_size(scale, drawer.height);
        if let Err(error) =
            host.view
                .present_cropped(&pixmap, (pad_left, pad_top), (card.width, card.height))
        {
            eprintln!("[QuotaPacer] lane popover presentation failed: {error}");
        }
        // Node bounds include the shadow margin that this view crops off.
        for (id, node) in &mut a11y_snap.tree.nodes {
            if *id == ROOT_NODE_ID {
                node.set_transform(Affine::translate(Vec2::new(
                    -f64::from(pad_left),
                    -f64::from(pad_top),
                )));
            }
        }
        host.view.update_a11y(a11y_snap);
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

        if let Some(host) = popover_host() {
            if host.panel.isVisible() {
                let was_key = host.panel.isKeyWindow();
                let parent = host.panel.parentWindow();
                if let Some(parent) = &parent {
                    parent.removeChildWindow(&host.panel);
                }
                host.panel.orderOut(None);
                if let Some(parent) = parent.filter(|_| was_key) {
                    parent.makeKeyWindow();
                }
            }
            host.view.release_image();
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

    fn ensure_panel(
        &self,
        app: &AppHandle,
        drawer: &LaneDrawerModel,
        mtm: MainThreadMarker,
    ) -> Result<PopoverHost, String> {
        if let Some(host) = popover_host() {
            return Ok(host);
        }
        let panel = SurfacePanel::new(mtm, true);
        panel.setHasShadow(true);
        let content = panel
            .contentView()
            .ok_or("the lane popover has no content view")?;
        let view = SurfaceView::install(&content, mtm);
        view.set_corner_radius(CARD_CORNER_RADIUS);
        view.take_key_events();

        let app_for_a11y = app.clone();
        view.attach_a11y(
            &drawer.aria_label,
            Arc::new(move |action, ctrl_id, _| {
                if let Some(ctrl) = app_for_a11y.try_state::<Arc<NativeOverlayController>>() {
                    ctrl.handle_popover_a11y_action(&app_for_a11y, action, ctrl_id);
                }
            }),
        );

        let app_for_input = app.clone();
        let app_for_scale = app.clone();
        let app_for_key = app.clone();
        view.set_handlers(
            move |event| InputOutcome {
                cursor: app_for_input
                    .try_state::<Arc<NativeOverlayController>>()
                    .map_or(CursorKind::Arrow, |ctrl| {
                        ctrl.handle_popover_input(&app_for_input, event)
                    }),
                begin_drag: false,
            },
            move |new_scale| {
                if let Some(ctrl) = app_for_scale.try_state::<Arc<NativeOverlayController>>() {
                    ctrl.on_popover_scale_changed(new_scale);
                }
            },
            move |is_key| {
                if let Some(ctrl) = app_for_key.try_state::<Arc<NativeOverlayController>>() {
                    ctrl.on_popover_focus_changed(&app_for_key, PopoverSide::Popover, is_key);
                }
            },
        );

        let host = PopoverHost { panel, view };
        POPOVER_HOST.with(|cell| *cell.borrow_mut() = Some(host.clone()));
        Ok(host)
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
