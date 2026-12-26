//! AppKit surface shared by the native overlay, lane popover, tooltip, and Settings window.
//!
//! `SurfaceView` is a layer-backed `NSView` that shows a `tiny-skia` pixmap as its layer
//! contents, turns AppKit events into `WindowInputEvent`, and exposes the AccessKit tree to
//! VoiceOver. `SurfacePanel` hosts it in windows that must not activate the app.
//!
//! AppKit calls back into the view synchronously from many of its own methods, so nothing here
//! keeps an ivar borrowed while calling AppKit or a handler.

#![cfg(target_os = "macos")]

use crate::native_overlay::a11y::{
    minimal_tree, A11yActionWithData, A11yTreeSnapshot, ControlNodeIds, SharedActionHandler,
    SharedActivation,
};
use crate::native_overlay::layout::{ControlId, CursorKind, KeyEvent, WindowInputEvent};
use accesskit::{NodeId, TreeUpdate};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{
    define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSColor, NSCursor, NSEvent,
    NSEventModifierFlags, NSPanel, NSScreen, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSViewLayerContentsRedrawPolicy, NSWindow, NSWindowAnimationBehavior,
    NSWindowDidBecomeKeyNotification, NSWindowDidResignKeyNotification, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use tiny_skia::Pixmap;

/// What the owner of a surface wants done after an input event.
#[derive(Clone, Copy)]
pub struct InputOutcome {
    pub cursor: CursorKind,
    pub begin_drag: bool,
}

#[derive(Clone)]
struct Handlers {
    input: Rc<dyn Fn(WindowInputEvent) -> InputOutcome>,
    scale_changed: Rc<dyn Fn(f64)>,
    key_changed: Rc<dyn Fn(bool)>,
}

struct SurfaceA11y {
    adapter: accesskit_macos::Adapter,
    activation: SharedActivation,
    latest_tree: Arc<Mutex<TreeUpdate>>,
    control_map: Arc<Mutex<HashMap<NodeId, ControlId>>>,
    control_node_ids: ControlNodeIds,
}

#[derive(Default)]
pub struct SurfaceIvars {
    handlers: RefCell<Option<Handlers>>,
    image: RefCell<Option<CFRetained<CGImage>>>,
    a11y: RefCell<Option<SurfaceA11y>>,
    /// Added to event coordinates when the view shows only part of the painted frame.
    origin_px: Cell<(i32, i32)>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements, and SurfaceView does not implement Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "QuotaPacerSurfaceView"]
    #[ivars = SurfaceIvars]
    pub struct SurfaceView;

    unsafe impl NSObjectProtocol for SurfaceView {}

    impl SurfaceView {
        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            self.apply_image();
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        // The overlay reacts to the first click while another app is active, as on Windows.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.hover(event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.hover(event);
        }

        // The view that got the press also gets the drag, so sliders need no explicit capture.
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.hover(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.dispatch(WindowInputEvent::Leave);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if let Some(window) = self.window() {
                window.makeFirstResponder(Some(self));
            }
            let (x, y) = self.event_px(event);
            if event
                .modifierFlags()
                .contains(NSEventModifierFlags::Control)
            {
                self.dispatch(WindowInputEvent::RightUp { x, y });
                return;
            }
            let outcome = self.dispatch(WindowInputEvent::LeftDown { x, y });
            if outcome.is_some_and(|outcome| outcome.begin_drag) {
                if let Some(window) = self.window() {
                    window.performWindowDragWithEvent(event);
                }
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let (x, y) = self.event_px(event);
            self.dispatch(WindowInputEvent::LeftUp { x, y });
            if !self.contains_pointer() {
                self.dispatch(WindowInputEvent::Leave);
            }
        }

        // macOS opens context menus on the press, not the release.
        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            let (x, y) = self.event_px(event);
            self.dispatch(WindowInputEvent::RightUp { x, y });
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let delta = wheel_delta(event.scrollingDeltaY(), event.hasPreciseScrollingDeltas());
            if delta != 0 {
                self.dispatch(WindowInputEvent::Wheel { delta });
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let flags = event.modifierFlags();
            if flags.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control) {
                return;
            }
            let shift = flags.contains(NSEventModifierFlags::Shift);
            let cmd_or_ctrl = flags.contains(NSEventModifierFlags::Command)
                || flags.contains(NSEventModifierFlags::Control);
            if cmd_or_ctrl && event.keyCode() == 1 {
                self.dispatch(WindowInputEvent::Key(KeyEvent::Save));
                return;
            }
            if let Some(key) = map_key_code(event.keyCode(), shift) {
                self.dispatch(WindowInputEvent::Key(key));
            }
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn view_did_change_backing_properties(&self) {
            // SAFETY: NSView implements this method with the same signature.
            unsafe {
                let _: () = msg_send![super(self), viewDidChangeBackingProperties];
            }
            let handlers = self.handlers();
            if let (Some(handlers), Some(window)) = (handlers, self.window()) {
                (handlers.scale_changed)(window.backingScaleFactor());
            }
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn view_did_move_to_window(&self) {
            // SAFETY: NSView implements this method with the same signature.
            unsafe {
                let _: () = msg_send![super(self), viewDidMoveToWindow];
            }
            self.observe_window_key_state();
        }

        #[unsafe(method(quotaPacerWindowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &NSNotification) {
            self.key_state_changed(true);
        }

        #[unsafe(method(quotaPacerWindowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            self.key_state_changed(false);
        }

        // AccessKit answers these three; it autoreleases what it returns.
        #[unsafe(method(accessibilityChildren))]
        fn accessibility_children(&self) -> *mut AnyObject {
            self.with_a11y(|a11y| a11y.adapter.view_children(&mut a11y.activation).cast())
        }

        #[unsafe(method(accessibilityFocusedUIElement))]
        fn accessibility_focused_ui_element(&self) -> *mut AnyObject {
            self.with_a11y(|a11y| a11y.adapter.focus(&mut a11y.activation).cast())
        }

        #[unsafe(method(accessibilityHitTest:))]
        fn accessibility_hit_test(&self, point: NSPoint) -> *mut AnyObject {
            let point = accesskit_macos::NSPoint::new(point.x, point.y);
            self.with_a11y(|a11y| {
                a11y.adapter
                    .hit_test(point, &mut a11y.activation)
                    .cast()
            })
        }
    }
);

impl SurfaceView {
    /// Creates a surface that fills `parent` and follows its size.
    pub fn install(parent: &NSView, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SurfaceIvars::default());
        let bounds = parent.bounds();
        // SAFETY: `initWithFrame:` is NSView's designated initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: bounds] };
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        view.setWantsLayer(true);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::OnSetNeedsDisplay);
        // `ActiveAlways`: the overlay shows hover states and tooltips while another app is active.
        // SAFETY: The owner is the view itself, which removes the area when it is deallocated.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        parent.addSubview(&view);
        view
    }

    /// Sends the window's key events here, also after AppKit first shows the window and resets
    /// the first responder.
    pub fn take_key_events(&self) {
        if let Some(window) = self.window() {
            window.setInitialFirstResponder(Some(self));
            window.makeFirstResponder(Some(self));
        }
    }

    pub fn set_handlers(
        &self,
        input: impl Fn(WindowInputEvent) -> InputOutcome + 'static,
        scale_changed: impl Fn(f64) + 'static,
        key_changed: impl Fn(bool) + 'static,
    ) {
        let handlers = Handlers {
            input: Rc::new(input),
            scale_changed: Rc::new(scale_changed),
            key_changed: Rc::new(key_changed),
        };
        let previous = self.ivars().handlers.replace(Some(handlers));
        drop(previous);
    }

    /// Stops callbacks and removes the view from its window.
    pub fn detach(&self) {
        let handlers = self.ivars().handlers.take();
        let a11y = self.ivars().a11y.take();
        self.removeFromSuperview();
        self.release_image();
        drop((handlers, a11y));
    }

    /// Clips the layer to rounded corners, which also shapes the window shadow.
    pub fn set_corner_radius(&self, radius: f64) {
        if let Some(layer) = self.layer() {
            layer.setCornerRadius(radius);
            layer.setMasksToBounds(true);
        }
    }

    pub fn set_opacity(&self, alpha: u8) {
        self.setAlphaValue(f64::from(alpha) / 255.0);
    }

    /// Shows the whole pixmap.
    pub fn present(&self, pixmap: &Pixmap) -> Result<(), String> {
        self.ivars().origin_px.set((0, 0));
        self.set_image(pixmap.data(), pixmap.width(), pixmap.height())
    }

    /// Shows the `width` by `height` part of the pixmap at `(left, top)`. Event coordinates stay
    /// relative to the whole pixmap.
    pub fn present_cropped(
        &self,
        pixmap: &Pixmap,
        (left, top): (i32, i32),
        (width, height): (u32, u32),
    ) -> Result<(), String> {
        let bytes = crop_rgba(
            pixmap.data(),
            pixmap.width(),
            pixmap.height(),
            (left, top),
            (width, height),
        )
        .ok_or("the cropped area lies outside the painted frame")?;
        self.ivars().origin_px.set((left, top));
        self.set_image(&bytes, width, height)
    }

    fn set_image(&self, rgba: &[u8], width: u32, height: u32) -> Result<(), String> {
        let image = cg_image(rgba, width as usize, height as usize)
            .ok_or("Core Graphics could not create the frame image")?;
        self.ivars().image.replace(Some(image));
        self.setNeedsDisplay(true);
        Ok(())
    }

    /// Frees the frame while the window is hidden.
    pub fn release_image(&self) {
        self.ivars().image.take();
        self.apply_image();
    }

    fn apply_image(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let image = self.ivars().image.borrow().clone();
        // SAFETY: CGImage is a documented type for layer contents.
        unsafe { layer.setContents(image.as_deref().map(|image| image.as_ref())) };
    }

    /// Exposes `title` and later snapshots to VoiceOver.
    pub fn attach_a11y(&self, title: &str, on_action: A11yActionWithData) {
        let size = self.bounds().size;
        let latest_tree = Arc::new(Mutex::new(minimal_tree(title, size.width, size.height)));
        let control_map = Arc::new(Mutex::new(HashMap::new()));
        // AccessKit keeps its tree borrowed while it reports an action. Handling the action
        // repaints and updates that tree, so it has to wait for the next main-queue turn.
        let deferred: A11yActionWithData = Arc::new(move |action, control, data| {
            let on_action = Arc::clone(&on_action);
            DispatchQueue::main().exec_async(move || on_action(action, control, data));
        });
        let view: *const Self = self;
        // SAFETY: `self` is a live NSView, and AccessKit keeps only a weak reference to it.
        let adapter = unsafe {
            accesskit_macos::Adapter::new(
                view.cast_mut().cast(),
                false,
                SharedActionHandler {
                    control_map: Arc::clone(&control_map),
                    on_action: deferred,
                },
            )
        };
        self.ivars().a11y.replace(Some(SurfaceA11y {
            adapter,
            activation: SharedActivation {
                latest_tree: Arc::clone(&latest_tree),
            },
            latest_tree,
            control_map,
            control_node_ids: ControlNodeIds::default(),
        }));
    }

    pub fn update_a11y(&self, snapshot: A11yTreeSnapshot) {
        let events = {
            let mut slot = self.ivars().a11y.borrow_mut();
            let Some(a11y) = slot.as_mut() else {
                return;
            };
            let snapshot = a11y.control_node_ids.remap(snapshot);
            if let Ok(mut map) = a11y.control_map.lock() {
                *map = snapshot.control_map;
            }
            if let Ok(mut latest) = a11y.latest_tree.lock() {
                *latest = snapshot.tree.clone();
            }
            a11y.adapter.update_if_active(|| snapshot.tree)
        };
        // Posting a notification can make AppKit query this view again.
        if let Some(events) = events {
            events.raise();
        }
    }

    fn with_a11y(&self, query: impl FnOnce(&mut SurfaceA11y) -> *mut AnyObject) -> *mut AnyObject {
        self.ivars()
            .a11y
            .try_borrow_mut()
            .ok()
            .and_then(|mut slot| slot.as_mut().map(query))
            .unwrap_or(std::ptr::null_mut())
    }

    /// Whether the pointer is over the view, for events a menu's own event loop has swallowed.
    pub fn contains_pointer(&self) -> bool {
        let Some(window) = self.window() else {
            return false;
        };
        let point = self.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
        let size = self.bounds().size;
        point.x >= 0.0 && point.y >= 0.0 && point.x < size.width && point.y < size.height
    }

    fn handlers(&self) -> Option<Handlers> {
        self.ivars().handlers.borrow().clone()
    }

    fn dispatch(&self, event: WindowInputEvent) -> Option<InputOutcome> {
        let handlers = self.handlers()?;
        Some((handlers.input)(event))
    }

    fn hover(&self, event: &NSEvent) {
        let (x, y) = self.event_px(event);
        if let Some(outcome) = self.dispatch(WindowInputEvent::Hover { x, y }) {
            // Set on every move: AppKit restores the arrow whenever it rebuilds cursor rects.
            match outcome.cursor {
                CursorKind::Hand => NSCursor::pointingHandCursor(),
                CursorKind::NotAllowed => NSCursor::operationNotAllowedCursor(),
                // AppKit has no public wait cursor.
                CursorKind::Arrow | CursorKind::Wait => NSCursor::arrowCursor(),
            }
            .set();
        }
    }

    fn event_px(&self, event: &NSEvent) -> (i32, i32) {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let scale = self
            .window()
            .map_or(1.0, |window| window.backingScaleFactor());
        view_point_to_px(
            (point.x, point.y),
            self.bounds().size.height,
            scale,
            self.ivars().origin_px.get(),
        )
    }

    fn key_state_changed(&self, is_key: bool) {
        let events = self
            .ivars()
            .a11y
            .borrow_mut()
            .as_mut()
            .and_then(|a11y| a11y.adapter.update_view_focus_state(is_key));
        if let Some(events) = events {
            events.raise();
        }
        if let Some(handlers) = self.handlers() {
            (handlers.key_changed)(is_key);
        }
    }

    fn observe_window_key_state(&self) {
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: Both selectors are defined above and take the notification. AppKit drops
        // observers that have been deallocated.
        unsafe {
            center.removeObserver(self);
            if let Some(window) = self.window() {
                center.addObserver_selector_name_object(
                    self,
                    sel!(quotaPacerWindowDidBecomeKey:),
                    Some(NSWindowDidBecomeKeyNotification),
                    Some(&window),
                );
                center.addObserver_selector_name_object(
                    self,
                    sel!(quotaPacerWindowDidResignKey:),
                    Some(NSWindowDidResignKeyNotification),
                    Some(&window),
                );
            }
        }
    }
}

pub struct PanelIvars {
    can_become_key: bool,
}

define_class!(
    // SAFETY: NSPanel has no subclassing requirements, and SurfacePanel does not implement Drop.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "QuotaPacerSurfacePanel"]
    #[ivars = PanelIvars]
    pub struct SurfacePanel;

    unsafe impl NSObjectProtocol for SurfacePanel {}

    impl SurfacePanel {
        // Borderless windows refuse key status unless they override this.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            self.ivars().can_become_key
        }
    }
);

impl SurfacePanel {
    /// A hidden, transparent, borderless panel that never activates the app.
    pub fn new(mtm: MainThreadMarker, can_become_key: bool) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PanelIvars { can_become_key });
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
        // SAFETY: This is NSPanel's designated initializer with matching argument types.
        let panel: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: rect,
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: true
            ]
        };
        // SAFETY: `Retained` owns the panel, so closing it must not release it as well.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setHidesOnDeactivate(false);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        panel
    }
}

/// Moves and resizes `window` in one step. `(x, y)` is the top-left corner in tao's physical
/// screen coordinates and the size is logical.
///
/// tao applies its own size and position changes in later main-queue turns, which would show the
/// new frame stretched to the old size.
pub fn set_window_rect(
    window: &NSWindow,
    (x, y): (i32, i32),
    (width, height): (f64, f64),
    scale: f64,
    mtm: MainThreadMarker,
) {
    let Some(primary) = NSScreen::screens(mtm).firstObject() else {
        return;
    };
    let (left, bottom) = appkit_origin((x, y), height, scale, primary.frame().size.height);
    window.setFrame_display(
        NSRect::new(NSPoint::new(left, bottom), NSSize::new(width, height)),
        false,
    );
}

/// Converts a top-left origin in physical pixels, y down, to AppKit's bottom-left origin in
/// points, y up from the bottom of the primary screen.
fn appkit_origin(
    (x, y): (i32, i32),
    height: f64,
    scale: f64,
    primary_screen_height: f64,
) -> (f64, f64) {
    let scale = scale.max(1.0);
    (
        f64::from(x) / scale,
        primary_screen_height - f64::from(y) / scale - height,
    )
}

/// Converts a point in the unflipped view to physical pixels from its top-left corner.
fn view_point_to_px(
    (x, y): (f64, f64),
    view_height: f64,
    scale: f64,
    origin_px: (i32, i32),
) -> (i32, i32) {
    (
        (x * scale).floor() as i32 + origin_px.0,
        ((view_height - y) * scale).floor() as i32 + origin_px.1,
    )
}

/// Expresses a scroll as Windows wheel units, which the overlay turns into 36 logical pixels per
/// 120. A trackpad already reports pixels; a wheel reports lines.
fn wheel_delta(delta_y: f64, precise: bool) -> i16 {
    let units = if precise {
        delta_y / 36.0 * 120.0
    } else {
        delta_y * 120.0
    };
    // The cast saturates.
    units.round() as i16
}

/// Maps a virtual key code, which does not depend on the keyboard layout.
fn map_key_code(code: u16, shift: bool) -> Option<KeyEvent> {
    Some(match code {
        48 => KeyEvent::Tab { shift },
        36 | 76 => KeyEvent::Enter,
        49 => KeyEvent::Space,
        53 => KeyEvent::Escape,
        109 if shift => KeyEvent::ContextMenu,
        110 => KeyEvent::ContextMenu,
        115 => KeyEvent::Home,
        116 => KeyEvent::PageUp,
        119 => KeyEvent::End,
        121 => KeyEvent::PageDown,
        123 => KeyEvent::Left,
        124 => KeyEvent::Right,
        125 => KeyEvent::Down,
        126 => KeyEvent::Up,
        _ => return None,
    })
}

fn crop_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    (left, top): (i32, i32),
    (crop_width, crop_height): (u32, u32),
) -> Option<Vec<u8>> {
    let left = u32::try_from(left).ok()?;
    let top = u32::try_from(top).ok()?;
    if left.checked_add(crop_width)? > width || top.checked_add(crop_height)? > height {
        return None;
    }
    let stride = width as usize * 4;
    let row_len = crop_width as usize * 4;
    let mut out = Vec::with_capacity(row_len * crop_height as usize);
    for row in top..top + crop_height {
        let start = row as usize * stride + left as usize * 4;
        out.extend_from_slice(rgba.get(start..start + row_len)?);
    }
    Some(out)
}

/// Wraps a copy of premultiplied RGBA8 pixels, first row at the top.
fn cg_image(rgba: &[u8], width: usize, height: usize) -> Option<CFRetained<CGImage>> {
    if width == 0 || height == 0 || rgba.len() != width * height * 4 {
        return None;
    }
    let data = CFData::from_bytes(rgba);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    // SAFETY: Reading an immutable Core Graphics constant.
    let color_space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: The provider holds `height` rows of `width * 4` bytes, and a null decode array
    // selects the default mapping.
    unsafe {
        CGImage::new(
            width,
            height,
            8,
            32,
            width * 4,
            Some(&color_space),
            CGBitmapInfo(
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            ),
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_graphics::CGImage;

    #[test]
    fn screen_origin_flips_around_the_primary_screen() {
        // 300x72 at (100, 50) points on a 2x display with a 900pt tall primary screen.
        assert_eq!(
            appkit_origin((200, 100), 72.0, 2.0, 900.0),
            (100.0, 900.0 - 50.0 - 72.0)
        );
        // A display above the primary one has negative y in tao coordinates.
        assert_eq!(
            appkit_origin((0, -1600), 72.0, 2.0, 900.0),
            (0.0, 900.0 + 800.0 - 72.0)
        );
    }

    #[test]
    fn view_points_become_top_left_pixels() {
        assert_eq!(view_point_to_px((10.0, 62.0), 72.0, 2.0, (0, 0)), (20, 20));
        assert_eq!(view_point_to_px((0.0, 72.0), 72.0, 2.0, (32, 20)), (32, 20));
    }

    #[test]
    fn trackpad_scroll_moves_the_overlay_by_the_same_distance() {
        let delta = wheel_delta(-36.0, true);
        assert_eq!(delta, -120);
        assert_eq!(wheel_delta(1.0, false), 120);
        assert_eq!(wheel_delta(1.0e9, false), i16::MAX);
    }

    #[test]
    fn navigation_keys_map_by_key_code() {
        assert_eq!(map_key_code(48, true), Some(KeyEvent::Tab { shift: true }));
        assert_eq!(map_key_code(53, false), Some(KeyEvent::Escape));
        assert_eq!(map_key_code(109, false), None);
        assert_eq!(map_key_code(109, true), Some(KeyEvent::ContextMenu));
        assert_eq!(map_key_code(0, false), None);
    }

    #[test]
    fn cropping_keeps_only_the_requested_rows_and_columns() {
        let rgba: Vec<u8> = (0..3 * 3).flat_map(|pixel| [pixel; 4]).collect();
        let cropped = crop_rgba(&rgba, 3, 3, (1, 1), (2, 2)).unwrap();
        let expected: Vec<u8> = [4u8, 5, 7, 8]
            .into_iter()
            .flat_map(|pixel| [pixel; 4])
            .collect();
        assert_eq!(cropped, expected);
        assert!(crop_rgba(&rgba, 3, 3, (2, 0), (2, 2)).is_none());
        assert!(crop_rgba(&rgba, 3, 3, (-1, 0), (2, 2)).is_none());
    }

    #[test]
    fn frame_image_has_the_pixmap_size() {
        let image = cg_image(&[255; 4 * 6], 3, 2).unwrap();
        assert_eq!(CGImage::width(Some(&image)), 3);
        assert_eq!(CGImage::height(Some(&image)), 2);
        assert!(cg_image(&[255; 4], 3, 2).is_none());
    }
}
