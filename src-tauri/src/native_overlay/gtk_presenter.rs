//! GTK3 `DrawingArea` + Cairo `ImageSurface(Format::ARgb32)` presenter, rounded-rect
//! `input_shape_combine_region` click-through helper, cursor cache, and GDK input wiring.

#![cfg(target_os = "linux")]
#![allow(dead_code)]

use crate::native_overlay::file_portal::{self, PortalResult};
use crate::native_overlay::layout::{CursorKind, KeyEvent, WindowInputEvent};
use crate::native_overlay::linux_a11y::QpDrawingArea;
use gdk::prelude::*;
use gtk::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Once;
use tiny_skia::Pixmap;

/// Returns `true` when running on a Wayland GDK display (`GdkWaylandDisplay`).
pub fn is_wayland_display() -> bool {
    gdk::Display::default()
        .map(|d| d.type_().name() == "GdkWaylandDisplay")
        .unwrap_or(false)
}

/// Ensures transparent GTK CSS is installed once for the screen so GTK3 theme backgrounds
/// never bleed behind rounded transparent overlay/popover/tooltip corners.
pub fn ensure_transparent_css(screen: &gdk::Screen) {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let provider = gtk::CssProvider::new();
        let _ = provider.load_from_data(
            b".qp-native-surface, .qp-native-surface box, .qp-native-surface drawingarea { \
              background-color: transparent; background-image: none; border: none; box-shadow: none; }",
        );
        gtk::StyleContext::add_provider_for_screen(
            screen,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });
}

/// Configures RGBA visual and transparent styling on a GTK3 window before it is realized.
pub fn configure_transparent_gtk_window(window: &gtk::Window) {
    window.set_app_paintable(true);
    window.style_context().add_class("qp-native-surface");
    if let Some(screen) = gtk::prelude::GtkWindowExt::screen(window) {
        ensure_transparent_css(&screen);
        if let Some(visual) = screen.rgba_visual() {
            window.set_visual(Some(&visual));
        }
    }
}

/// Copies premultiplied RGBA8 `tiny-skia::Pixmap` bytes into Cairo's native-endian
/// premultiplied `Format::ARgb32` buffer (BGRA8 on little-endian x86_64/aarch64).
pub fn copy_rgba_to_cairo_argb32(
    src: &[u8],
    width: usize,
    height: usize,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let row_bytes = width * 4;
    for y in 0..height {
        let src_row = &src[y * row_bytes..(y + 1) * row_bytes];
        let dst_row = &mut dst[y * dst_stride..y * dst_stride + row_bytes];
        #[cfg(target_endian = "little")]
        {
            for (d, s) in dst_row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_row.as_chunks::<4>().0.iter())
            {
                d[0] = s[2]; // B
                d[1] = s[1]; // G
                d[2] = s[0]; // R
                d[3] = s[3]; // A
            }
        }
        #[cfg(target_endian = "big")]
        {
            for (d, s) in dst_row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_row.as_chunks::<4>().0.iter())
            {
                d[0] = s[3]; // A
                d[1] = s[0]; // R
                d[2] = s[1]; // G
                d[3] = s[2]; // B
            }
        }
    }
}

/// Computes horizontal scanline rectangles `(x, y, w, h)` covering a rounded rectangle
/// `(rx, ry, rw, rh)` with corner radius `radius`. Used to construct exact `cairo::Region`
/// input shapes for transparent corner click-through on both X11 and Wayland.
pub fn rounded_rect_scanlines(
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
    radius: i32,
) -> Vec<(i32, i32, i32, i32)> {
    if rw <= 0 || rh <= 0 {
        return Vec::new();
    }
    let r = radius.max(0).min(rw / 2).min(rh / 2);
    if r == 0 {
        return vec![(rx, ry, rw, rh)];
    }

    let mut rects = Vec::with_capacity((r * 2 + 1) as usize);
    let rf = r as f64;
    for dy in 0..r {
        // Distance from circle center at (r, r) for scanline `dy` (midpoint dy + 0.5).
        let cy = rf - (dy as f64 + 0.5);
        let dx = (rf * rf - cy * cy).max(0.0).sqrt();
        let inset = (rf - dx).floor() as i32;
        let span_w = (rw - inset * 2).max(1);
        rects.push((rx + inset, ry + dy, span_w, 1));
        rects.push((rx + inset, ry + rh - 1 - dy, span_w, 1));
    }
    let mid_h = rh - r * 2;
    if mid_h > 0 {
        rects.push((rx, ry + r, rw, mid_h));
    }
    rects
}

/// Builds a `cairo::Region` matching a rounded rectangle in logical coordinates.
pub fn build_rounded_rect_region(rx: i32, ry: i32, rw: i32, rh: i32, radius: i32) -> cairo::Region {
    let region = cairo::Region::create();
    for (x, y, w, h) in rounded_rect_scanlines(rx, ry, rw, rh, radius) {
        let _ = region.union_rectangle(&cairo::RectangleInt::new(x, y, w, h));
    }
    region
}

/// Applies a rounded-rectangle input shape to `window` so alpha=0 outer pixels pass clicks
/// through to windows underneath on both X11 (SHAPE) and Wayland (`wl_surface.set_input_region`).
pub fn apply_rounded_input_shape(window: &gtk::Window, rx: i32, ry: i32, rw: i32, rh: i32, r: i32) {
    if let Some(gdk_win) = window.window() {
        let region = build_rounded_rect_region(rx, ry, rw, rh, r);
        gdk_win.input_shape_combine_region(&region, 0, 0);
    }
}

/// Applies an empty input shape so the entire window is 100% click-through (for tooltips).
pub fn apply_empty_input_shape(window: &gtk::Window) {
    if let Some(gdk_win) = window.window() {
        let empty = cairo::Region::create();
        gdk_win.input_shape_combine_region(&empty, 0, 0);
    }
}

struct CairoFrameState {
    surface: Option<cairo::ImageSurface>,
    width_px: i32,
    height_px: i32,
    scale: f64,
    group_alpha: u8,
}

/// Single-threaded GTK3 `DrawingArea` + reusable Cairo `ImageSurface(Format::ARgb32)` presenter.
pub struct CairoPresenter {
    drawing_area: QpDrawingArea,
    frame: Rc<RefCell<CairoFrameState>>,
}

impl CairoPresenter {
    pub fn new() -> Self {
        let drawing_area = QpDrawingArea::new();
        drawing_area.set_app_paintable(true);
        drawing_area.set_can_focus(true);
        drawing_area.set_hexpand(true);
        drawing_area.set_vexpand(true);

        let frame = Rc::new(RefCell::new(CairoFrameState {
            surface: None,
            width_px: 0,
            height_px: 0,
            scale: 1.0,
            group_alpha: 255,
        }));

        let frame_for_draw = Rc::clone(&frame);
        drawing_area.connect_draw(move |widget, cr| {
            let st = frame_for_draw.borrow();
            let composited = widget.screen().map(|s| s.is_composited()).unwrap_or(true);
            if let Some(ref surface) = st.surface {
                surface.set_device_scale(st.scale.max(1.0), st.scale.max(1.0));
                if !composited {
                    // Minimal X11 without compositor: paint opaque dark backdrop instead of black garbage.
                    cr.set_operator(cairo::Operator::Source);
                    cr.set_source_rgb(
                        0x12 as f64 / 255.0,
                        0x14 as f64 / 255.0,
                        0x19 as f64 / 255.0,
                    );
                    let _ = cr.paint();
                    cr.set_operator(cairo::Operator::Over);
                    let _ = cr.set_source_surface(surface, 0.0, 0.0);
                    let _ = cr.paint();
                } else if st.group_alpha == 255 {
                    cr.set_operator(cairo::Operator::Source);
                    let _ = cr.set_source_surface(surface, 0.0, 0.0);
                    let _ = cr.paint();
                } else {
                    cr.set_operator(cairo::Operator::Clear);
                    let _ = cr.paint();
                    cr.set_operator(cairo::Operator::Over);
                    let _ = cr.set_source_surface(surface, 0.0, 0.0);
                    let _ = cr.paint_with_alpha(f64::from(st.group_alpha) / 255.0);
                }
            } else if composited {
                cr.set_operator(cairo::Operator::Clear);
                let _ = cr.paint();
            }
            glib::Propagation::Stop
        });

        Self {
            drawing_area,
            frame,
        }
    }

    pub fn widget(&self) -> &QpDrawingArea {
        &self.drawing_area
    }

    pub fn present(&mut self, pixmap: &Pixmap, scale: f64, group_alpha: u8) -> Result<(), String> {
        let w = pixmap.width() as i32;
        let h = pixmap.height() as i32;
        if w <= 0 || h <= 0 {
            return Err("empty pixmap".to_string());
        }
        {
            let mut st = self.frame.borrow_mut();
            if st.width_px != w || st.height_px != h || st.surface.is_none() {
                let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h)
                    .map_err(|e| format!("cairo ImageSurface::create failed: {e}"))?;
                st.surface = Some(surface);
                st.width_px = w;
                st.height_px = h;
            }
            st.scale = scale.max(1.0);
            st.group_alpha = group_alpha;
            if let Some(ref mut surface) = st.surface {
                let stride = surface.stride() as usize;
                {
                    let mut data = surface
                        .data()
                        .map_err(|e| format!("cairo ImageSurface::data failed: {e}"))?;
                    copy_rgba_to_cairo_argb32(
                        pixmap.data(),
                        w as usize,
                        h as usize,
                        &mut data,
                        stride,
                    );
                }
                surface.mark_dirty();
            }
        }
        self.drawing_area.queue_draw();
        Ok(())
    }

    pub fn present_cached_with_alpha(&mut self, group_alpha: u8) {
        {
            let mut st = self.frame.borrow_mut();
            if st.surface.is_none() {
                return;
            }
            st.group_alpha = group_alpha;
        }
        self.drawing_area.queue_draw();
    }

    /// Drops the backing Cairo `ImageSurface` immediately (called when hiding tooltip/popover).
    pub fn release_surface(&mut self) {
        let mut st = self.frame.borrow_mut();
        st.surface = None;
        st.width_px = 0;
        st.height_px = 0;
    }
}

/// Per-window cached GDK cursors to avoid re-allocating `gdk::Cursor` on every motion event.
pub struct CursorCache {
    current: CursorKind,
    arrow: Option<gdk::Cursor>,
    hand: Option<gdk::Cursor>,
    not_allowed: Option<gdk::Cursor>,
    wait: Option<gdk::Cursor>,
}

impl CursorCache {
    pub fn new() -> Self {
        Self {
            current: CursorKind::Arrow,
            arrow: None,
            hand: None,
            not_allowed: None,
            wait: None,
        }
    }

    pub fn apply(&mut self, widget: &gtk::Widget, kind: CursorKind) {
        if self.current == kind {
            return;
        }
        self.current = kind;
        let Some(gdk_win) = widget.window() else {
            return;
        };
        let display = gdk_win.display();
        let slot = match kind {
            CursorKind::Arrow => {
                if self.arrow.is_none() {
                    self.arrow = gdk::Cursor::from_name(&display, "default");
                }
                self.arrow.as_ref()
            }
            CursorKind::Hand => {
                if self.hand.is_none() {
                    self.hand = gdk::Cursor::from_name(&display, "pointer");
                }
                self.hand.as_ref()
            }
            CursorKind::NotAllowed => {
                if self.not_allowed.is_none() {
                    self.not_allowed = gdk::Cursor::from_name(&display, "not-allowed");
                }
                self.not_allowed.as_ref()
            }
            CursorKind::Wait => {
                if self.wait.is_none() {
                    self.wait = gdk::Cursor::from_name(&display, "wait");
                }
                self.wait.as_ref()
            }
        };
        gdk_win.set_cursor(slot);
    }
}

/// Maps a GDK key press event into our platform-independent `KeyEvent`.
pub fn map_gdk_key(keyval: gdk::keys::Key, state: gdk::ModifierType) -> Option<KeyEvent> {
    let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
    let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    if ctrl && (keyval == gdk::keys::constants::s || keyval == gdk::keys::constants::S) {
        return Some(KeyEvent::Save);
    }
    if keyval == gdk::keys::constants::Tab {
        Some(KeyEvent::Tab { shift })
    } else if keyval == gdk::keys::constants::ISO_Left_Tab {
        Some(KeyEvent::Tab { shift: true })
    } else if keyval == gdk::keys::constants::Return || keyval == gdk::keys::constants::KP_Enter {
        Some(KeyEvent::Enter)
    } else if keyval == gdk::keys::constants::space || keyval == gdk::keys::constants::KP_Space {
        Some(KeyEvent::Space)
    } else if keyval == gdk::keys::constants::Escape {
        Some(KeyEvent::Escape)
    } else if keyval == gdk::keys::constants::Menu || (keyval == gdk::keys::constants::F10 && shift)
    {
        Some(KeyEvent::ContextMenu)
    } else if keyval == gdk::keys::constants::Up || keyval == gdk::keys::constants::KP_Up {
        Some(KeyEvent::Up)
    } else if keyval == gdk::keys::constants::Down || keyval == gdk::keys::constants::KP_Down {
        Some(KeyEvent::Down)
    } else if keyval == gdk::keys::constants::Left || keyval == gdk::keys::constants::KP_Left {
        Some(KeyEvent::Left)
    } else if keyval == gdk::keys::constants::Right || keyval == gdk::keys::constants::KP_Right {
        Some(KeyEvent::Right)
    } else if keyval == gdk::keys::constants::Home || keyval == gdk::keys::constants::KP_Home {
        Some(KeyEvent::Home)
    } else if keyval == gdk::keys::constants::End || keyval == gdk::keys::constants::KP_End {
        Some(KeyEvent::End)
    } else if keyval == gdk::keys::constants::Page_Up || keyval == gdk::keys::constants::KP_Page_Up
    {
        Some(KeyEvent::PageUp)
    } else if keyval == gdk::keys::constants::Page_Down
        || keyval == gdk::keys::constants::KP_Page_Down
    {
        Some(KeyEvent::PageDown)
    } else {
        None
    }
}

/// Outcome returned by the DrawingArea input callback so left-click on non-interactive
/// surfaces can immediately trigger `gtk_window.begin_move_drag` with the live GDK press serial.
pub struct InputDispatchOutcome {
    pub cursor: CursorKind,
    pub begin_drag: bool,
}

/// Connects pointer, scroll, keyboard, and scale-factor events on `drawing_area`.
pub fn connect_drawing_area_events<F, S>(
    drawing_area: &QpDrawingArea,
    gtk_window: gtk::Window,
    on_event: F,
    on_scale_changed: S,
) where
    F: Fn(WindowInputEvent) -> InputDispatchOutcome + 'static,
    S: Fn(f64) + 'static,
{
    drawing_area.add_events(
        gdk::EventMask::POINTER_MOTION_MASK
            | gdk::EventMask::ENTER_NOTIFY_MASK
            | gdk::EventMask::LEAVE_NOTIFY_MASK
            | gdk::EventMask::BUTTON_PRESS_MASK
            | gdk::EventMask::BUTTON_RELEASE_MASK
            | gdk::EventMask::SCROLL_MASK
            | gdk::EventMask::SMOOTH_SCROLL_MASK
            | gdk::EventMask::KEY_PRESS_MASK,
    );

    let on_event = Rc::new(on_event);
    let cursors = Rc::new(RefCell::new(CursorCache::new()));

    {
        let on_event = Rc::clone(&on_event);
        let cursors = Rc::clone(&cursors);
        drawing_area.connect_motion_notify_event(move |widget, ev| {
            let scale = f64::from(widget.scale_factor().max(1));
            let (lx, ly) = ev.position();
            let outcome = on_event(WindowInputEvent::Hover {
                x: (lx * scale).round() as i32,
                y: (ly * scale).round() as i32,
            });
            cursors
                .borrow_mut()
                .apply(widget.upcast_ref::<gtk::Widget>(), outcome.cursor);
            glib::Propagation::Stop
        });
    }

    {
        let on_event = Rc::clone(&on_event);
        let cursors = Rc::clone(&cursors);
        drawing_area.connect_leave_notify_event(move |widget, ev| {
            if ev.detail() == gdk::NotifyType::Inferior {
                return glib::Propagation::Proceed;
            }
            let outcome = on_event(WindowInputEvent::Leave);
            cursors
                .borrow_mut()
                .apply(widget.upcast_ref::<gtk::Widget>(), outcome.cursor);
            glib::Propagation::Proceed
        });
    }

    {
        let on_event = Rc::clone(&on_event);
        let cursors = Rc::clone(&cursors);
        let win = gtk_window.downgrade();
        drawing_area.connect_button_press_event(move |widget, ev| {
            widget.grab_focus();
            let scale = f64::from(widget.scale_factor().max(1));
            let (lx, ly) = ev.position();
            let px = (lx * scale).round() as i32;
            let py = (ly * scale).round() as i32;
            match ev.button() {
                1 => {
                    let outcome = on_event(WindowInputEvent::LeftDown { x: px, y: py });
                    cursors
                        .borrow_mut()
                        .apply(widget.upcast_ref::<gtk::Widget>(), outcome.cursor);
                    if outcome.begin_drag {
                        let (rx, ry) = ev.root();
                        if let Some(win) = win.upgrade() {
                            win.begin_move_drag(1, rx.round() as i32, ry.round() as i32, ev.time());
                        }
                    }
                    glib::Propagation::Stop
                }
                3 => {
                    // Dispatch context menu on button press so Wayland xdg_popup menus get the
                    // live press input serial (matching GTK3/Mutter conventions).
                    let outcome = on_event(WindowInputEvent::RightUp { x: px, y: py });
                    cursors
                        .borrow_mut()
                        .apply(widget.upcast_ref::<gtk::Widget>(), outcome.cursor);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
    }

    {
        let on_event = Rc::clone(&on_event);
        let cursors = Rc::clone(&cursors);
        drawing_area.connect_button_release_event(move |widget, ev| {
            if ev.button() == 1 {
                let scale = f64::from(widget.scale_factor().max(1));
                let (lx, ly) = ev.position();
                let outcome = on_event(WindowInputEvent::LeftUp {
                    x: (lx * scale).round() as i32,
                    y: (ly * scale).round() as i32,
                });
                cursors
                    .borrow_mut()
                    .apply(widget.upcast_ref::<gtk::Widget>(), outcome.cursor);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }

    {
        let on_event = Rc::clone(&on_event);
        drawing_area.connect_scroll_event(move |_, ev| {
            let delta = match ev.direction() {
                gdk::ScrollDirection::Up => 120i16,
                gdk::ScrollDirection::Down => -120i16,
                gdk::ScrollDirection::Smooth => {
                    let (_, dy) = ev.delta();
                    (-dy * 120.0)
                        .round()
                        .clamp(i16::MIN as f64, i16::MAX as f64) as i16
                }
                _ => 0,
            };
            if delta != 0 {
                let _ = on_event(WindowInputEvent::Wheel { delta });
            }
            glib::Propagation::Stop
        });
    }

    {
        let on_event = Rc::clone(&on_event);
        drawing_area.connect_key_press_event(move |_, ev| {
            if let Some(key) = map_gdk_key(ev.keyval(), ev.state()) {
                let _ = on_event(WindowInputEvent::Key(key));
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }

    drawing_area.connect_scale_factor_notify(move |widget| {
        let scale = f64::from(widget.scale_factor().max(1));
        on_scale_changed(scale);
    });
}

/// Opens the desktop file picker asynchronously on the GTK main thread.
pub fn pick_cli_file_async<F>(parent: &gtk::ApplicationWindow, title: &str, on_selected: F)
where
    F: FnOnce(PathBuf) + 'static,
{
    choose_cli_file_async(parent, title, move |path| {
        if let Some(path) = path {
            on_selected(path);
        }
    });
}

/// Shows the desktop's own dialog through the XDG Desktop Portal, so it runs
/// outside this process. When no portal answers, GTK's in-process dialog opens
/// instead. `completion` runs once with the chosen path, or `None` on cancel.
pub fn choose_cli_file_async<F>(parent: &gtk::ApplicationWindow, title: &str, completion: F)
where
    F: FnOnce(Option<PathBuf>) + 'static,
{
    let fallback_parent = parent.clone();
    let fallback_title = title.to_string();
    file_portal::open_file(parent.upcast_ref(), title, move |result| match result {
        PortalResult::Answered(path) => completion(path),
        PortalResult::Unavailable => {
            choose_with_gtk_dialog(&fallback_parent, &fallback_title, completion)
        }
    });
}

fn choose_with_gtk_dialog<F>(parent: &gtk::ApplicationWindow, title: &str, completion: F)
where
    F: FnOnce(Option<PathBuf>) + 'static,
{
    let dialog = gtk::FileChooserNative::new(
        Some(title),
        Some(parent),
        gtk::FileChooserAction::Open,
        None,
        None,
    );
    let holder: Rc<RefCell<Option<gtk::FileChooserNative>>> =
        Rc::new(RefCell::new(Some(dialog.clone())));
    dialog.set_modal(true);
    let cb = RefCell::new(Some(completion));
    dialog.connect_response(move |dlg, response| {
        let path = if response == gtk::ResponseType::Accept {
            dlg.filename()
        } else {
            None
        };
        dlg.destroy();
        holder.borrow_mut().take();
        if let Some(f) = cb.borrow_mut().take() {
            f(path);
        }
    });
    dialog.show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_to_cairo_argb32_swaps_red_and_blue_on_little_endian() {
        let src = [0x12u8, 0x34, 0x56, 0x80, 0xAA, 0xBB, 0xCC, 0xFF];
        let mut dst = [0u8; 8];
        copy_rgba_to_cairo_argb32(&src, 2, 1, &mut dst, 8);
        #[cfg(target_endian = "little")]
        assert_eq!(dst, [0x56, 0x34, 0x12, 0x80, 0xCC, 0xBB, 0xAA, 0xFF]);
        #[cfg(target_endian = "big")]
        assert_eq!(dst, [0x80, 0x12, 0x34, 0x56, 0xFF, 0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn rounded_rect_scanlines_exclude_outer_corners_and_cover_interior() {
        let rects = rounded_rect_scanlines(0, 0, 300, 72, 14);
        assert!(!rects.is_empty());
        let contains = |px: i32, py: i32| {
            rects
                .iter()
                .any(|&(x, y, w, h)| px >= x && px < x + w && py >= y && py < y + h)
        };
        // Extreme outer corners are excluded (click-through)
        assert!(!contains(0, 0));
        assert!(!contains(299, 0));
        assert!(!contains(0, 71));
        assert!(!contains(299, 71));
        // Card center and inner edges are included
        assert!(contains(150, 36));
        assert!(contains(14, 0));
        assert!(contains(0, 14));
        assert!(contains(299, 57));
    }
}
