//! Large lane popover: one small owned window drawn over the overlay's lane
//! column, right under the clicked lane (or right above it near the bottom of
//! the work area). The overlay itself never changes size or position for it.
//!
//! Flow: the overlay sends `show_lane_popover` with the lane's rect; the popover
//! webview renders that lane's drawer and answers `lane_popover_ready` with its
//! height; only then is the window placed and shown, so it never flashes stale
//! content. Focus loss on both windows (light dismiss), `Esc`, a drag, hiding or
//! resizing the overlay all close it and tell the overlay through
//! `ui://lane-popover-closed`.

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::Duration;
use tauri::webview::Color;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

pub const LANE_POPOVER_LABEL: &str = "lane-popover";
const MAIN_WINDOW_LABEL: &str = "main";
/// The popover sits in the overlay's lane column: 8px in from its left edge and
/// as wide as the drawer used to be (360 − 2 × 8).
const LANE_POPOVER_INSET_X: f64 = 8.0;
const LANE_POPOVER_WIDTH: f64 = 344.0;
/// Logical gap between the clicked lane and the popover.
const LANE_POPOVER_GAP: f64 = 2.0;
/// The tallest drawer is 322px; anything larger is clamped.
const LANE_POPOVER_MAX_HEIGHT: f64 = 340.0;
const LANE_POPOVER_INITIAL_HEIGHT: f64 = 174.0;
/// Focus can hop between the overlay and the popover (WebView2 child windows
/// may take focus briefly); only a loss that lasts this long dismisses.
const DISMISS_DEBOUNCE: Duration = Duration::from_millis(100);
/// `--surface-2`: painted before the page loads so the first frame is not white.
const POPOVER_SURFACE: Color = Color(0x18, 0x1b, 0x21, 0xff);

pub const SHOW_EVENT: &str = "ui://lane-popover-show";
pub const CLEAR_EVENT: &str = "ui://lane-popover-clear";
pub const CLOSED_EVENT: &str = "ui://lane-popover-closed";

/// Lane rect in logical pixels of the overlay's client area (top/bottom only:
/// the popover always uses the overlay's lane column horizontally).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LaneAnchor {
    pub top: f64,
    pub bottom: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PopoverPlacement {
    Below,
    Above,
}

pub fn clamp_popover_height(height: f64) -> Option<f64> {
    (height.is_finite() && height > 0.0).then(|| height.min(LANE_POPOVER_MAX_HEIGHT))
}

/// Physical popover size for a drawer height at the overlay's scale factor.
pub fn lane_popover_size(scale: f64, height: f64) -> PhysicalSize<u32> {
    PhysicalSize::new(
        (LANE_POPOVER_WIDTH * scale).round() as u32,
        (height * scale).round() as u32,
    )
}

/// Where the popover goes, in physical pixels.
///
/// - X: always the overlay's lane column (`overlay.x + 8`), never flipped to a
///   side; only pulled back inside the work area when the overlay itself hangs
///   off the screen edge.
/// - Y: right under the lane (`lane.bottom + 2`), drawn over the lanes below it
///   and past the overlay's bottom edge if needed. When that would cross the work
///   area bottom it flips right above the lane (`lane.top − 2 − height`), so the
///   clicked lane stays visible. If neither fits, the side with more room wins
///   and the popover is clamped into the work area.
pub fn lane_popover_position(
    overlay_position: PhysicalPosition<i32>,
    scale: f64,
    lane: LaneAnchor,
    popover_size: PhysicalSize<u32>,
    work_position: PhysicalPosition<i32>,
    work_size: PhysicalSize<u32>,
) -> (PhysicalPosition<i32>, PopoverPlacement) {
    let px = |logical: f64| (logical * scale).round() as i64;
    let width = i64::from(popover_size.width);
    let height = i64::from(popover_size.height);
    let work_left = i64::from(work_position.x);
    let work_top = i64::from(work_position.y);
    let work_right = work_left + i64::from(work_size.width);
    let work_bottom = work_top + i64::from(work_size.height);

    let x = (i64::from(overlay_position.x) + px(LANE_POPOVER_INSET_X))
        .clamp(work_left, (work_right - width).max(work_left));

    let overlay_y = i64::from(overlay_position.y);
    let below = overlay_y + px(lane.bottom + LANE_POPOVER_GAP);
    let above_bottom = overlay_y + px(lane.top - LANE_POPOVER_GAP);
    let above = above_bottom - height;
    let (y, placement) = if below + height <= work_bottom {
        (below, PopoverPlacement::Below)
    } else if above >= work_top {
        (above, PopoverPlacement::Above)
    } else if work_bottom - below >= above_bottom - work_top {
        (below, PopoverPlacement::Below)
    } else {
        (above, PopoverPlacement::Above)
    };
    let y = y.clamp(work_top, (work_bottom - height).max(work_top));
    (PhysicalPosition::new(x as i32, y as i32), placement)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PopoverSide {
    Main,
    Popover,
}

/// Light dismiss: the popover closes once neither the overlay nor the popover
/// has focus. Every focus gain, open and close bumps the generation, so a
/// pending check from an older focus loss never closes a newer popover.
#[derive(Debug, Default)]
pub struct LightDismiss {
    open: bool,
    main_focused: bool,
    popover_focused: bool,
    generation: u64,
}

impl LightDismiss {
    pub fn opened(&mut self) {
        self.open = true;
        self.generation += 1;
    }

    pub fn closed(&mut self) {
        self.open = false;
        self.popover_focused = false;
        self.generation += 1;
    }

    /// Records a focus change; returns the generation to re-check after the
    /// debounce when an open popover may have lost focus to another app.
    pub fn focus_changed(&mut self, side: PopoverSide, focused: bool) -> Option<u64> {
        match side {
            PopoverSide::Main => self.main_focused = focused,
            PopoverSide::Popover => self.popover_focused = focused,
        }
        if focused {
            self.generation += 1;
            return None;
        }
        self.open.then_some(self.generation)
    }

    pub fn should_dismiss(&self, generation: u64) -> bool {
        self.open && self.generation == generation && !self.main_focused && !self.popover_focused
    }
}

/// What the popover webview should render (sent on show and read on mount).
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanePopoverContent {
    pub request_id: u64,
    pub window_id: String,
}

#[derive(Clone, Debug)]
struct PopoverRequest {
    content: LanePopoverContent,
    anchor: LaneAnchor,
    height: f64,
    /// The webview confirmed it rendered this request at least once.
    ready: bool,
}

#[derive(Debug, PartialEq)]
pub enum ShowAction {
    /// The same lane is already requested: only move it (lane moved/scrolled).
    Reposition,
    /// Warm hidden window: emit content and show immediately with the known height.
    ShowNow(LanePopoverContent),
    /// Cold window or visible lane switch: render first, then apply on `ready`.
    Render(LanePopoverContent),
}

#[derive(Debug, Default)]
pub struct LanePopoverState {
    dismiss: LightDismiss,
    request: Option<PopoverRequest>,
    next_request_id: u64,
    webview_mounted: bool,
}

impl LanePopoverState {
    pub fn mark_mounted(&mut self) {
        self.webview_mounted = true;
    }

    pub fn show(&mut self, window_id: String, anchor: LaneAnchor, height: f64) -> ShowAction {
        let was_open = self.request.is_some();
        if let Some(request) = self.request.as_mut() {
            // Same lane (scrolled board, layout tick): keep the request, move it.
            // Before the first ready this only updates where it will open.
            if request.content.window_id == window_id {
                request.anchor = anchor;
                return ShowAction::Reposition;
            }
        }
        self.next_request_id += 1;
        let content = LanePopoverContent {
            request_id: self.next_request_id,
            window_id,
        };
        let show_now = self.webview_mounted && !was_open;
        self.request = Some(PopoverRequest {
            content: content.clone(),
            anchor,
            height,
            ready: show_now,
        });
        self.dismiss.opened();
        if show_now {
            ShowAction::ShowNow(content)
        } else {
            ShowAction::Render(content)
        }
    }

    /// The webview rendered `request_id` at `height`; returns where to lay it
    /// out when the window is not yet shown or its height changed.
    pub fn ready(&mut self, request_id: u64, height: f64) -> Option<(LaneAnchor, f64)> {
        let request = self.request.as_mut()?;
        if request.content.request_id != request_id {
            return None;
        }
        let next_height = clamp_popover_height(height).unwrap_or(request.height);
        let unchanged = request.ready && (request.height - next_height).abs() < 0.5;
        request.height = next_height;
        request.ready = true;
        (!unchanged).then_some((request.anchor, request.height))
    }

    /// Anchor and height of the popover currently on screen.
    pub fn layout(&self) -> Option<(LaneAnchor, f64)> {
        self.request
            .as_ref()
            .filter(|request| request.ready)
            .map(|request| (request.anchor, request.height))
    }

    pub fn content(&self) -> Option<LanePopoverContent> {
        self.request.as_ref().map(|request| request.content.clone())
    }

    pub fn is_open(&self) -> bool {
        self.request.is_some()
    }

    /// Closes the popover; returns whether it was open.
    pub fn close(&mut self) -> bool {
        let was_open = self.request.take().is_some();
        self.dismiss.closed();
        was_open
    }

    pub fn focus_changed(&mut self, side: PopoverSide, focused: bool) -> Option<u64> {
        self.dismiss.focus_changed(side, focused)
    }

    /// Closes the popover when the focus loss recorded at `generation` stuck.
    pub fn dismiss_if_unfocused(&mut self, generation: u64) -> bool {
        self.dismiss.should_dismiss(generation) && self.close()
    }
}

#[derive(Default)]
pub struct LanePopover {
    state: Mutex<LanePopoverState>,
    create_lock: Mutex<()>,
}

fn with_state<T>(app: &AppHandle, f: impl FnOnce(&mut LanePopoverState) -> T) -> Option<T> {
    let popover = app.try_state::<LanePopover>()?;
    let mut state = popover.state.lock().ok()?;
    Some(f(&mut state))
}

pub fn content(app: &AppHandle) -> Option<LanePopoverContent> {
    with_state(app, |state| {
        state.mark_mounted();
        state.content()
    })
    .flatten()
}

pub fn show(
    app: &AppHandle,
    window_id: String,
    anchor: LaneAnchor,
    height: f64,
) -> Result<(), String> {
    let height = clamp_popover_height(height).unwrap_or(LANE_POPOVER_INITIAL_HEIGHT);
    let action = with_state(app, |state| state.show(window_id, anchor, height))
        .ok_or_else(|| "팝오버 상태를 잠글 수 없습니다.".to_string())?;
    match action {
        ShowAction::Reposition => apply_layout(app),
        ShowAction::ShowNow(content) => {
            ensure_window(app)?;
            let _ = app.emit_to(LANE_POPOVER_LABEL, SHOW_EVENT, content);
            apply_layout(app)
        }
        ShowAction::Render(content) => {
            ensure_window(app)?;
            // A freshly created webview reads the request on mount instead.
            let _ = app.emit_to(LANE_POPOVER_LABEL, SHOW_EVENT, content);
            Ok(())
        }
    }
}

pub fn ready(app: &AppHandle, request_id: u64, height: f64) -> Result<(), String> {
    if with_state(app, |state| state.ready(request_id, height))
        .flatten()
        .is_some()
    {
        apply_layout(app)?;
    }
    Ok(())
}

/// Hides the popover. `notify_main` tells the overlay to clear its open lane
/// (not needed when the overlay itself asked).
pub fn close(app: &AppHandle, notify_main: bool) {
    #[cfg(any(windows, target_os = "linux"))]
    crate::native_overlay::close_popover(app, notify_main);
    let was_open = with_state(app, |state| state.close()).unwrap_or(false);
    hide_popover_window(app);
    if was_open {
        let _ = app.emit_to(LANE_POPOVER_LABEL, CLEAR_EVENT, ());
    }
    if was_open && notify_main {
        let _ = app.emit_to(MAIN_WINDOW_LABEL, CLOSED_EVENT, ());
    }
}

fn hide_popover_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window(LANE_POPOVER_LABEL) else {
        return;
    };
    #[cfg(target_os = "macos")]
    macos_child::detach_and_hide(app, &window);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window.hide();
    }
}

pub fn is_open(app: &AppHandle) -> bool {
    with_state(app, |state| state.is_open()).unwrap_or(false)
}

pub fn on_focus_changed(app: &AppHandle, side: PopoverSide, focused: bool) {
    let Some(Some(generation)) = with_state(app, |state| state.focus_changed(side, focused)) else {
        return;
    };
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("lane-popover-dismiss".to_string())
        .spawn(move || {
            std::thread::sleep(DISMISS_DEBOUNCE);
            if with_state(&app, |state| state.dismiss_if_unfocused(generation)).unwrap_or(false) {
                hide_popover_window(&app);
                let _ = app.emit_to(LANE_POPOVER_LABEL, CLEAR_EVENT, ());
                let _ = app.emit_to(MAIN_WINDOW_LABEL, CLOSED_EVENT, ());
            }
        });
}

/// Creates the popover window lazily on first open; afterwards it is only
/// hidden/shown.
///
/// On macOS, calling `.parent(&main)` during creation triggers AppKit's
/// `addChildWindow:ordered:NSWindowAbove`, which orders an otherwise hidden
/// window onto the screen as an empty dark rectangle. macOS therefore defers
/// parent attachment until `apply_layout` shows the ready popover, and detaches
/// before hiding in `hide_popover_window`.
fn ensure_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(window) = app.get_webview_window(LANE_POPOVER_LABEL) {
        return Ok(window);
    }
    let popover = app
        .try_state::<LanePopover>()
        .ok_or_else(|| "팝오버 상태를 찾을 수 없습니다.".to_string())?;
    let _guard = popover
        .create_lock
        .lock()
        .map_err(|_| "팝오버 생성 잠금을 얻을 수 없습니다.".to_string())?;
    if let Some(window) = app.get_webview_window(LANE_POPOVER_LABEL) {
        return Ok(window);
    }
    #[cfg(not(target_os = "macos"))]
    let main = app
        .get_webview_window(MAIN_WINDOW_LABEL)
        .ok_or_else(|| "오버레이 창을 찾을 수 없습니다.".to_string())?;
    let builder = WebviewWindowBuilder::new(
        app,
        LANE_POPOVER_LABEL,
        WebviewUrl::App("index.html".into()),
    )
    .title("QuotaPacer")
    .inner_size(LANE_POPOVER_WIDTH, LANE_POPOVER_INITIAL_HEIGHT)
    .decorations(false)
    .transparent(false)
    .shadow(true)
    .skip_taskbar(true)
    .always_on_top(true)
    .resizable(false)
    .minimizable(false)
    .maximizable(false)
    .focused(false)
    .focusable(false)
    .visible(false)
    .background_color(POPOVER_SURFACE);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.parent(&main).map_err(|error| error.to_string())?;
    let window = builder.build().map_err(|error| error.to_string())?;
    let handle = app.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Focused(focused) => on_focus_changed(&handle, PopoverSide::Popover, *focused),
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            close(&handle, true);
        }
        _ => {}
    });
    Ok(window)
}

/// Compensates for any invisible frame Windows adds around a borderless window
/// with `shadow(true)` so `inner_position` lands on `target_inner`.
fn outer_position_for_inner(
    target_inner: PhysicalPosition<i32>,
    frame_offset: (i32, i32),
) -> PhysicalPosition<i32> {
    PhysicalPosition::new(
        target_inner.x - frame_offset.0,
        target_inner.y - frame_offset.1,
    )
}

fn popover_frame_offset(window: &WebviewWindow) -> (i32, i32) {
    match (window.outer_position(), window.inner_position()) {
        (Ok(outer), Ok(inner)) => (inner.x - outer.x, inner.y - outer.y),
        _ => (0, 0),
    }
}

/// Places the popover for the current request against the overlay and shows it.
fn apply_layout(app: &AppHandle) -> Result<(), String> {
    let Some(Some((anchor, height))) = with_state(app, |state| state.layout()) else {
        return Ok(());
    };
    let (Some(main), Some(popover)) = (
        app.get_webview_window(MAIN_WINDOW_LABEL),
        app.get_webview_window(LANE_POPOVER_LABEL),
    ) else {
        return Ok(());
    };
    let overlay_position = main
        .inner_position()
        .or_else(|_| main.outer_position())
        .map_err(|error| error.to_string())?;
    let Some(monitor) = main.current_monitor().ok().flatten() else {
        return Ok(());
    };
    let scale = monitor.scale_factor();
    let size = lane_popover_size(scale, height);
    let (target_inner, _) = lane_popover_position(
        overlay_position,
        scale,
        anchor,
        size,
        monitor.work_area().position,
        monitor.work_area().size,
    );
    let position = outer_position_for_inner(target_inner, popover_frame_offset(&popover));
    // Position first, then a physical size: moving onto a monitor with another
    // scale factor must not rescale the popover after it was sized.
    popover
        .set_position(position)
        .map_err(|error| error.to_string())?;
    popover.set_size(size).map_err(|error| error.to_string())?;
    let updated_position = outer_position_for_inner(target_inner, popover_frame_offset(&popover));
    if updated_position != position {
        popover
            .set_position(updated_position)
            .map_err(|error| error.to_string())?;
    }
    if !popover.is_visible().unwrap_or(false) {
        popover.show().map_err(|error| error.to_string())?;
    }
    #[cfg(target_os = "macos")]
    macos_child::attach_child_window(app, &main, &popover);
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos_child {
    use std::ffi::{c_char, c_void};
    use tauri::{AppHandle, Manager, WebviewWindow};

    const NS_WINDOW_ABOVE: isize = 1;

    #[link(name = "objc")]
    extern "C" {
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    pub fn attach_child_window(app: &AppHandle, main: &WebviewWindow, popover: &WebviewWindow) {
        let app_check = app.clone();
        let main = main.clone();
        let popover = popover.clone();
        let _ = app.run_on_main_thread(move || {
            if !super::is_open(&app_check) {
                return;
            }
            let (Ok(parent_ptr), Ok(child_ptr)) = (main.ns_window(), popover.ns_window()) else {
                return;
            };
            if parent_ptr.is_null() || child_ptr.is_null() {
                return;
            }
            unsafe {
                let sel = sel_registerName(c"addChildWindow:ordered:".as_ptr());
                let msg_send: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, isize) =
                    std::mem::transmute::<
                        unsafe extern "C" fn(),
                        unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, isize),
                    >(objc_msgSend);
                msg_send(parent_ptr, sel, child_ptr, NS_WINDOW_ABOVE);
            }
        });
    }

    pub fn detach_and_hide(app: &AppHandle, popover: &WebviewWindow) {
        let main = app.get_webview_window(super::MAIN_WINDOW_LABEL);
        let popover = popover.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(main) = main {
                if let (Ok(parent_ptr), Ok(child_ptr)) = (main.ns_window(), popover.ns_window()) {
                    if !parent_ptr.is_null() && !child_ptr.is_null() {
                        unsafe {
                            let sel = sel_registerName(c"removeChildWindow:".as_ptr());
                            let msg_send: unsafe extern "C" fn(
                                *mut c_void,
                                *mut c_void,
                                *mut c_void,
                            ) = std::mem::transmute::<
                                unsafe extern "C" fn(),
                                unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void),
                            >(objc_msgSend);
                            msg_send(parent_ptr, sel, child_ptr);
                        }
                    }
                }
            }
            let _ = popover.hide();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        clamp_popover_height, lane_popover_position, lane_popover_size, outer_position_for_inner,
        LaneAnchor, LanePopoverState, LightDismiss, PopoverPlacement, PopoverSide, ShowAction,
    };
    use tauri::{PhysicalPosition, PhysicalSize};

    const WORK_ORIGIN: PhysicalPosition<i32> = PhysicalPosition::new(0, 0);
    const WORK_1080: PhysicalSize<u32> = PhysicalSize::new(1920, 1040);

    fn lane(top: f64) -> LaneAnchor {
        LaneAnchor {
            top,
            bottom: top + 44.0,
        }
    }

    #[test]
    fn popover_opens_right_under_the_lane_in_the_lane_column() {
        // One provider at 100%: header 40, the 5h lane is 40..84.
        let overlay = PhysicalPosition::new(1544, 16);
        let size = lane_popover_size(1.0, 226.0);
        assert_eq!(size, PhysicalSize::new(344, 226));
        let (position, placement) =
            lane_popover_position(overlay, 1.0, lane(40.0), size, WORK_ORIGIN, WORK_1080);
        assert_eq!(placement, PopoverPlacement::Below);
        assert_eq!(position, PhysicalPosition::new(1552, 16 + 86));
        // Past the overlay's own bottom edge is fine: only the work area matters.
        let (position, placement) =
            lane_popover_position(overlay, 1.0, lane(84.0), size, WORK_ORIGIN, WORK_1080);
        assert_eq!(placement, PopoverPlacement::Below);
        assert_eq!(position.y, 16 + 130);
    }

    #[test]
    fn popover_flips_above_the_lane_near_the_work_area_bottom() {
        // Overlay parked at the bottom: 136px tall ending at 1040.
        let overlay = PhysicalPosition::new(1544, 904);
        let size = lane_popover_size(1.0, 322.0);
        let (position, placement) =
            lane_popover_position(overlay, 1.0, lane(84.0), size, WORK_ORIGIN, WORK_1080);
        assert_eq!(placement, PopoverPlacement::Above);
        // lane.top − 2 − 322 relative to the overlay; the lane itself stays visible.
        assert_eq!(position, PhysicalPosition::new(1552, 904 + 84 - 2 - 322));
        // Exactly fitting below still opens below.
        let fits = PhysicalPosition::new(1544, 1040 - 322 - 86);
        let (_, placement) =
            lane_popover_position(fits, 1.0, lane(40.0), size, WORK_ORIGIN, WORK_1080);
        assert_eq!(placement, PopoverPlacement::Below);
    }

    #[test]
    fn popover_takes_the_roomier_side_and_clamps_when_neither_fits() {
        let work = PhysicalSize::new(1280, 400);
        let size = lane_popover_size(1.0, 322.0);
        // Lane low in a short work area: more room above, clamped to the top.
        let (position, placement) = lane_popover_position(
            PhysicalPosition::new(100, 200),
            1.0,
            lane(40.0),
            size,
            WORK_ORIGIN,
            work,
        );
        assert_eq!(placement, PopoverPlacement::Above);
        assert_eq!(position.y, 0);
        // Lane high: more room below, clamped so the bottom stays on screen.
        let (position, placement) = lane_popover_position(
            PhysicalPosition::new(100, 20),
            1.0,
            lane(40.0),
            size,
            WORK_ORIGIN,
            work,
        );
        assert_eq!(placement, PopoverPlacement::Below);
        assert_eq!(position.y, 400 - 322);
    }

    #[test]
    fn popover_never_flips_sideways_and_only_clamps_an_off_screen_overlay() {
        let size = lane_popover_size(1.0, 174.0);
        // Overlay at the left and right edges: the popover stays in its column.
        for overlay_x in [0, 1560] {
            let (position, _) = lane_popover_position(
                PhysicalPosition::new(overlay_x, 16),
                1.0,
                lane(40.0),
                size,
                WORK_ORIGIN,
                WORK_1080,
            );
            assert_eq!(position.x, overlay_x + 8);
        }
        // Overlay dragged half off the right edge: pulled back inside, no flip.
        let (position, _) = lane_popover_position(
            PhysicalPosition::new(1800, 16),
            1.0,
            lane(40.0),
            size,
            WORK_ORIGIN,
            WORK_1080,
        );
        assert_eq!(position.x, 1920 - 344);
        // Secondary monitor on the left with a negative origin.
        let (position, _) = lane_popover_position(
            PhysicalPosition::new(-1928, 16),
            1.0,
            lane(40.0),
            size,
            PhysicalPosition::new(-1920, 0),
            WORK_1080,
        );
        assert_eq!(position.x, -1920);
    }

    #[test]
    fn popover_scales_with_the_overlay_monitor() {
        for (scale, width, height, x_inset, below) in [
            (1.0, 344, 270, 8, 86),
            (1.25, 430, 338, 10, 108),
            (1.5, 516, 405, 12, 129),
        ] {
            let size = lane_popover_size(scale, 270.0);
            assert_eq!(size, PhysicalSize::new(width, height));
            let (position, placement) = lane_popover_position(
                PhysicalPosition::new(1000, 20),
                scale,
                lane(40.0),
                size,
                WORK_ORIGIN,
                PhysicalSize::new(2560, 1400),
            );
            assert_eq!(placement, PopoverPlacement::Below);
            assert_eq!(position, PhysicalPosition::new(1000 + x_inset, 20 + below));
        }
        // 150% near the bottom flips above in physical pixels.
        let size = lane_popover_size(1.5, 322.0);
        let (position, placement) = lane_popover_position(
            PhysicalPosition::new(1000, 1400 - 204),
            1.5,
            lane(84.0),
            size,
            WORK_ORIGIN,
            PhysicalSize::new(2560, 1400),
        );
        assert_eq!(placement, PopoverPlacement::Above);
        assert_eq!(position.y, 1400 - 204 + 123 - 483);
    }

    #[test]
    fn popover_height_is_clamped_and_rejects_garbage() {
        assert_eq!(clamp_popover_height(322.0), Some(322.0));
        assert_eq!(clamp_popover_height(900.0), Some(340.0));
        assert_eq!(clamp_popover_height(0.0), None);
        assert_eq!(clamp_popover_height(-4.0), None);
        assert_eq!(clamp_popover_height(f64::NAN), None);
    }

    #[test]
    fn focus_moving_between_overlay_and_popover_keeps_it_open() {
        let mut dismiss = LightDismiss::default();
        dismiss.focus_changed(PopoverSide::Main, true);
        dismiss.opened();
        // WebView2 hands focus to the popover for a moment.
        let pending = dismiss.focus_changed(PopoverSide::Main, false).unwrap();
        dismiss.focus_changed(PopoverSide::Popover, true);
        assert!(!dismiss.should_dismiss(pending));
        // And back to the overlay.
        let pending = dismiss.focus_changed(PopoverSide::Popover, false).unwrap();
        dismiss.focus_changed(PopoverSide::Main, true);
        assert!(!dismiss.should_dismiss(pending));
    }

    #[test]
    fn clicking_another_app_dismisses_after_the_debounce() {
        let mut dismiss = LightDismiss::default();
        dismiss.focus_changed(PopoverSide::Main, true);
        dismiss.opened();
        let pending = dismiss.focus_changed(PopoverSide::Main, false).unwrap();
        assert!(dismiss.should_dismiss(pending));
        // The popover had focus and the user clicked elsewhere.
        let mut dismiss = LightDismiss::default();
        dismiss.opened();
        dismiss.focus_changed(PopoverSide::Popover, true);
        let pending = dismiss.focus_changed(PopoverSide::Popover, false).unwrap();
        assert!(dismiss.should_dismiss(pending));
    }

    #[test]
    fn newer_events_invalidate_a_pending_dismissal() {
        let mut dismiss = LightDismiss::default();
        dismiss.opened();
        let pending = dismiss.focus_changed(PopoverSide::Main, false).unwrap();
        // Re-opened for another lane before the check ran.
        dismiss.opened();
        assert!(!dismiss.should_dismiss(pending));
        // Closed and re-opened: still the old generation.
        let pending = dismiss.focus_changed(PopoverSide::Main, false).unwrap();
        dismiss.closed();
        dismiss.opened();
        assert!(!dismiss.should_dismiss(pending));
        // A closed popover never schedules a check.
        dismiss.closed();
        assert_eq!(dismiss.focus_changed(PopoverSide::Main, false), None);
    }

    #[test]
    fn popover_state_renders_new_lanes_and_repositions_the_shown_one() {
        let mut state = LanePopoverState::default();
        let ShowAction::Render(first) = state.show("codex:primary".into(), lane(40.0), 174.0)
        else {
            panic!("first show renders");
        };
        assert_eq!(
            state.layout(),
            None,
            "not laid out before the webview is ready"
        );
        // The board scrolled before the webview answered: same request, new anchor.
        assert_eq!(
            state.show("codex:primary".into(), lane(30.0), 174.0),
            ShowAction::Reposition
        );
        assert_eq!(state.layout(), None);
        assert_eq!(state.ready(first.request_id + 1, 174.0), None);
        assert_eq!(
            state.ready(first.request_id, 174.0),
            Some((lane(30.0), 174.0))
        );
        // Same lane again (scrolled board): only reposition.
        assert_eq!(
            state.show("codex:primary".into(), lane(20.0), 174.0),
            ShowAction::Reposition
        );
        assert_eq!(state.layout(), Some((lane(20.0), 174.0)));
        // Another lane swaps content without closing in between.
        let ShowAction::Render(second) = state.show("codex:secondary".into(), lane(84.0), 270.0)
        else {
            panic!("another lane renders");
        };
        assert!(state.is_open());
        assert_eq!(state.content(), Some(second.clone()));
        // A late ready for the old request is ignored.
        assert_eq!(state.ready(first.request_id, 174.0), None);
        // The webview's height wins (data changed between click and render).
        assert_eq!(
            state.ready(second.request_id, 322.0),
            Some((lane(84.0), 322.0))
        );
        assert!(state.close());
        assert!(!state.close());
        assert_eq!(state.content(), None);
    }

    #[test]
    fn popover_state_dismisses_only_when_both_windows_stay_unfocused() {
        let mut state = LanePopoverState::default();
        state.focus_changed(PopoverSide::Main, true);
        state.show("codex:primary".into(), lane(40.0), 174.0);
        let pending = state.focus_changed(PopoverSide::Main, false).unwrap();
        state.focus_changed(PopoverSide::Popover, true);
        assert!(!state.dismiss_if_unfocused(pending));
        assert!(state.is_open());
        let pending = state.focus_changed(PopoverSide::Popover, false).unwrap();
        assert!(state.dismiss_if_unfocused(pending));
        assert!(!state.is_open());
    }

    #[test]
    fn outer_position_compensates_for_invisible_shadow_frame_offset() {
        assert_eq!(
            outer_position_for_inner(PhysicalPosition::new(1308, 307), (8, 1)),
            PhysicalPosition::new(1300, 306)
        );
        assert_eq!(
            outer_position_for_inner(PhysicalPosition::new(1308, 307), (0, 0)),
            PhysicalPosition::new(1308, 307)
        );
    }

    #[test]
    fn mounted_hidden_popover_shows_immediately_and_skips_redundant_ready() {
        let mut state = LanePopoverState::default();
        // Before the webview mounts, the cold handshake waits for ready.
        assert!(matches!(
            state.show("codex:primary".into(), lane(40.0), 174.0),
            ShowAction::Render(_)
        ));
        state.close();

        // Once mounted after the first open, reopening from hidden shows right away.
        state.mark_mounted();
        let ShowAction::ShowNow(first) = state.show("codex:primary".into(), lane(40.0), 174.0)
        else {
            panic!("warm hidden popover should show immediately");
        };
        assert_eq!(state.layout(), Some((lane(40.0), 174.0)));
        // Same-height ready report is a no-op (no duplicate layout/show).
        assert_eq!(state.ready(first.request_id, 174.0), None);
        // If the drawer height actually changed, ready still adjusts it.
        assert_eq!(
            state.ready(first.request_id, 226.0),
            Some((lane(40.0), 226.0))
        );

        // Switching to another lane while visible renders first so the old lane
        // does not briefly stretch into the new height.
        let ShowAction::Render(second) = state.show("codex:secondary".into(), lane(84.0), 270.0)
        else {
            panic!("visible lane switch should render before resizing");
        };
        assert_eq!(
            state.ready(second.request_id, 270.0),
            Some((lane(84.0), 270.0))
        );
    }
}
