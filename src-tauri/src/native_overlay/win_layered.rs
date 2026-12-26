//! Win32 layered window presenter (`UpdateLayeredWindow` + cached premultiplied BGRA DIB),
//! window style helpers, and `SetWindowSubclass` input/DPI dispatcher.

#![cfg(windows)]
#![allow(dead_code)]

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tiny_skia::Pixmap;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetGuiResources};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_APPS, VK_DOWN,
    VK_ESCAPE, VK_F10, VK_NEXT, VK_PRIOR, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowLongPtrW, GetWindowRect, LoadCursorW, SendMessageW, SetCursor,
    SetWindowLongPtrW, SetWindowPos, UpdateLayeredWindow, GWLP_HWNDPARENT, GWL_EXSTYLE, HTCAPTION,
    HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_NO, IDC_WAIT, MSGF_MENU,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, ULW_ALPHA, WM_DPICHANGED, WM_ENTERIDLE,
    WM_EXITSIZEMOVE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(hwnd: HWND, attribute: u32, value: *const c_void, size: u32) -> i32;
}

const DWMWA_CLOAK: u32 = 13;

/// Single toggle controlling whether the main overlay window is hidden from Alt-Tab.
///
/// Current WebView overlay (`skip_taskbar(true)` via `ITaskbarList::DeleteTab`) is hidden from
/// the taskbar while still appearing in Alt-Tab (`HIDE_FROM_ALT_TAB = false`). Flipping this to
/// `true` adds `WS_EX_TOOLWINDOW` and strips `WS_EX_APPWINDOW` on the main overlay as well.
pub const HIDE_FROM_ALT_TAB: bool = false;

const GR_GDIOBJECTS: u32 = 0;
const GR_USEROBJECTS: u32 = 1;
pub const MAIN_SUBCLASS_UID: usize = 0x5150_0001;
pub const POPOVER_SUBCLASS_UID: usize = 0x5150_0002;

pub use crate::native_overlay::layout::{CursorKind, KeyEvent, WindowInputEvent};

pub type InputCallback = Box<dyn Fn(WindowInputEvent) -> CursorKind + Send + 'static>;

/// Reusable Win32 GDI DC + top-down 32-bit premultiplied BGRA DIB section.
/// Avoids per-frame `CreateCompatibleDC`/`CreateDIBSection` churn and guarantees zero GDI handle leaks.
pub struct LayeredPresenter {
    hwnd: HWND,
    mem_dc: HDC,
    hbm: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

// SAFETY: Access is serialized behind a Mutex / main UI thread ownership.
unsafe impl Send for LayeredPresenter {}

impl LayeredPresenter {
    pub fn new(hwnd: isize) -> Self {
        Self {
            hwnd,
            mem_dc: 0,
            hbm: 0,
            old_obj: 0,
            bits: ptr::null_mut(),
            width: 0,
            height: 0,
        }
    }

    pub fn release_surface(&mut self) {
        unsafe {
            if self.mem_dc != 0 {
                if self.old_obj != 0 {
                    SelectObject(self.mem_dc, self.old_obj);
                    self.old_obj = 0;
                }
                if self.hbm != 0 {
                    DeleteObject(self.hbm);
                    self.hbm = 0;
                }
                DeleteDC(self.mem_dc);
                self.mem_dc = 0;
            }
        }
        self.bits = ptr::null_mut();
        self.width = 0;
        self.height = 0;
    }

    fn ensure_surface(&mut self, w: i32, h: i32) -> Result<(), &'static str> {
        if self.width == w && self.height == h && self.mem_dc != 0 && !self.bits.is_null() {
            return Ok(());
        }
        self.release_surface();
        unsafe {
            let screen_dc = GetDC(0);
            if screen_dc == 0 {
                return Err("GetDC(0) failed");
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            ReleaseDC(0, screen_dc);
            if mem_dc == 0 {
                return Err("CreateCompatibleDC failed");
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed()],
            };
            let mut bits: *mut c_void = ptr::null_mut();
            let hbm = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
            if hbm == 0 || bits.is_null() {
                DeleteDC(mem_dc);
                return Err("CreateDIBSection failed");
            }
            let old_obj = SelectObject(mem_dc, hbm);
            self.mem_dc = mem_dc;
            self.hbm = hbm;
            self.old_obj = old_obj;
            self.bits = bits as *mut u8;
            self.width = w;
            self.height = h;
        }
        Ok(())
    }

    /// Copies a premultiplied RGBA `Pixmap` into the cached BGRA DIB and submits via `UpdateLayeredWindow`.
    /// `group_alpha` (0..=255) applies CSS-equivalent group opacity at DWM composition time.
    pub fn present(&mut self, pixmap: &Pixmap, group_alpha: u8) -> Result<(), &'static str> {
        let w = pixmap.width() as i32;
        let h = pixmap.height() as i32;
        if w <= 0 || h <= 0 {
            return Err("invalid pixmap dimensions");
        }
        self.ensure_surface(w, h)?;
        unsafe {
            let src = pixmap.data();
            let dst = std::slice::from_raw_parts_mut(self.bits, (w * h * 4) as usize);
            let (src_chunks, _) = src.as_chunks::<4>();
            let (dst_chunks, _) = dst.as_chunks_mut::<4>();
            for (s, d) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
        self.present_cached_with_alpha(group_alpha)
    }

    /// Updates ONLY the global group opacity (`SourceConstantAlpha`) without re-rasterizing pixels.
    pub fn present_cached_with_alpha(&self, group_alpha: u8) -> Result<(), &'static str> {
        if self.mem_dc == 0 || self.width <= 0 || self.height <= 0 {
            return Err("surface not initialized");
        }
        unsafe {
            // Defense guard: `tao::Window::show()` can overwrite `GWL_EXSTYLE` and strip `WS_EX_LAYERED`.
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            if (ex & WS_EX_LAYERED as isize) == 0 {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
            }
            let screen_dc = GetDC(0);
            if screen_dc == 0 {
                return Err("GetDC(0) failed");
            }
            let pt_src = POINT { x: 0, y: 0 };
            let size = SIZE {
                cx: self.width,
                cy: self.height,
            };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: group_alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let ok = UpdateLayeredWindow(
                self.hwnd,
                screen_dc,
                ptr::null(),
                &size,
                self.mem_dc,
                &pt_src,
                0,
                &blend,
                ULW_ALPHA,
            );
            ReleaseDC(0, screen_dc);
            if ok == 0 {
                return Err("UpdateLayeredWindow failed");
            }
        }
        Ok(())
    }

    pub fn dimensions(&self) -> (i32, i32) {
        (self.width, self.height)
    }
}

impl Drop for LayeredPresenter {
    fn drop(&mut self) {
        self.release_surface();
    }
}

pub fn configure_layered_styles(hwnd: isize, tool_window: bool, no_activate: bool) {
    unsafe {
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        ex |= WS_EX_LAYERED as isize;
        if tool_window {
            ex |= WS_EX_TOOLWINDOW as isize;
            ex &= !(WS_EX_APPWINDOW as isize);
        }
        if no_activate {
            ex |= WS_EX_NOACTIVATE as isize;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
    }
}

/// Hides a window from DWM composition, or shows it again, without changing its state.
///
/// tao's `show()` rewrites `GWL_EXSTYLE` without `WS_EX_LAYERED`, which turns a layered window
/// into an unpainted ordinary one until the next `UpdateLayeredWindow`; DWM can compose that
/// state as a white frame. Showing a window while it is cloaked, restoring the style and
/// presenting, and only then uncloaking keeps that frame off the screen.
pub fn set_cloaked(hwnd: isize, cloaked: bool) {
    let value = i32::from(cloaked);
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            &value as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

pub fn configure_tooltip_styles(hwnd: isize) {
    unsafe {
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        ex |= (WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW) as isize;
        ex &= !(WS_EX_APPWINDOW as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
    }
}

pub fn set_window_owner(child_hwnd: isize, owner_hwnd: isize) {
    unsafe {
        SetWindowLongPtrW(child_hwnd, GWLP_HWNDPARENT, owner_hwnd);
    }
}

pub fn ensure_topmost(hwnd: isize) {
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn get_ex_style(hwnd: isize) -> isize {
    unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) }
}

pub fn get_window_rect(hwnd: isize) -> (i32, i32, i32, i32) {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe {
        GetWindowRect(hwnd, &mut r);
    }
    (r.left, r.top, r.right - r.left, r.bottom - r.top)
}

pub fn set_window_pos_rect(hwnd: isize, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        SetWindowPos(hwnd, 0, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

pub fn set_window_topmost_rect(hwnd: isize, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
    }
}

pub fn screen_cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT { x: 0, y: 0 };
    let ok = unsafe { GetCursorPos(&mut pt) };
    (ok != 0).then_some((pt.x, pt.y))
}

pub fn extract_hwnd(window: &tauri::Window) -> Result<isize, String> {
    let handle = window.window_handle().map_err(|e| e.to_string())?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Ok(h.hwnd.get()),
        _ => Err("expected Win32 HWND".to_string()),
    }
}

pub fn query_gui_handles() -> (u32, u32) {
    unsafe {
        let proc = GetCurrentProcess();
        (
            GetGuiResources(proc, GR_GDIOBJECTS),
            GetGuiResources(proc, GR_USEROBJECTS),
        )
    }
}

/// Opens the native Windows file picker parented to `owner_hwnd` without pulling `TaskDialogIndirect`
/// (ComCtl32 v6), so unit-test harnesses without a SxS manifest link and run cleanly.
pub fn pick_file_dialog(owner_hwnd: isize, title: &str) -> Option<std::path::PathBuf> {
    let mut file_buf = vec![0u16; 4096];
    let title_wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner_hwnd;
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title_wide.as_ptr();
    ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(0);
    if len == 0 {
        return None;
    }
    let path = String::from_utf16_lossy(&file_buf[..len]);
    Some(std::path::PathBuf::from(path))
}

/// Packs non-negative physical shadow insets `(left, top, right, bottom)` into a single `u64`
/// for lock-free access inside `WM_NCHITTEST`.
pub fn pack_hit_insets(left: i32, top: i32, right: i32, bottom: i32) -> u64 {
    let l = left.clamp(0, u16::MAX as i32) as u64;
    let t = top.clamp(0, u16::MAX as i32) as u64;
    let r = right.clamp(0, u16::MAX as i32) as u64;
    let b = bottom.clamp(0, u16::MAX as i32) as u64;
    l | (t << 16) | (r << 32) | (b << 48)
}

pub fn unpack_hit_insets(packed: u64) -> (i32, i32, i32, i32) {
    (
        (packed & 0xffff) as i32,
        ((packed >> 16) & 0xffff) as i32,
        ((packed >> 32) & 0xffff) as i32,
        ((packed >> 48) & 0xffff) as i32,
    )
}

/// Returns `true` when window-local `(x, y)` lies inside the inner interactive card bounds
/// after excluding the outer shadow margins `(left, top, right, bottom)`.
pub fn hit_test_insets(
    client_x: i32,
    client_y: i32,
    win_w: i32,
    win_h: i32,
    insets: (i32, i32, i32, i32),
) -> bool {
    let (left, top, right, bottom) = insets;
    client_x >= left && client_x < win_w - right && client_y >= top && client_y < win_h - bottom
}

thread_local! {
    static DRAG_REQUESTED: Cell<bool> = const { Cell::new(false) };
}

/// Asks the input subclass to start an OS window move for the left press it is dispatching.
///
/// The move has to start before tao sees that `WM_LBUTTONDOWN`: tao captures the mouse on it,
/// and with the capture held a `WM_NCLBUTTONDOWN(HTCAPTION)` never enters the move loop.
pub fn request_drag() {
    DRAG_REQUESTED.with(|requested| requested.set(true));
}

struct SubclassState {
    tracking: Cell<bool>,
    cursor: Cell<CursorKind>,
    destroyed: Cell<bool>,
    hit_insets: Option<Arc<AtomicU64>>,
    callback: InputCallback,
}

pub fn install_input_subclass(
    hwnd: isize,
    uid: usize,
    callback: InputCallback,
) -> Result<(), &'static str> {
    install_input_subclass_with_insets(hwnd, uid, None, callback)
}

pub fn install_input_subclass_with_insets(
    hwnd: isize,
    uid: usize,
    hit_insets: Option<Arc<AtomicU64>>,
    callback: InputCallback,
) -> Result<(), &'static str> {
    let state = Rc::new(SubclassState {
        tracking: Cell::new(false),
        cursor: Cell::new(CursorKind::Arrow),
        destroyed: Cell::new(false),
        hit_insets,
        callback,
    });
    // The owning UI thread transfers one reference to the subclass until WM_NCDESTROY.
    let ptr = Rc::into_raw(state);
    let ok = unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), uid, ptr as usize) };
    if ok == 0 {
        unsafe { drop(Rc::from_raw(ptr)) };
        return Err("SetWindowSubclass failed");
    }
    Ok(())
}

fn is_shift_pressed() -> bool {
    unsafe { (GetKeyState(i32::from(VK_SHIFT)) as u16 & 0x8000) != 0 }
}

fn is_ctrl_pressed() -> bool {
    unsafe {
        (GetKeyState(i32::from(
            windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL,
        )) as u16
            & 0x8000)
            != 0
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid: usize,
    ref_data: usize,
) -> LRESULT {
    if ref_data == 0 {
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }
    let ptr = ref_data as *const SubclassState;
    if msg == WM_NCDESTROY {
        let state = Rc::from_raw(ptr);
        state.destroyed.set(true);
        let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), uid);
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }

    // A callback can synchronously dispatch another message or destroy the HWND.
    // Keep an independent reference and share state without an exclusive borrow.
    Rc::increment_strong_count(ptr);
    let state = Rc::from_raw(ptr);
    let dispatch = |event| state.cursor.set((state.callback)(event));
    match msg {
        WM_NCHITTEST => {
            if let Some(ref packed) = state.hit_insets {
                let insets = unpack_hit_insets(packed.load(Ordering::Relaxed));
                if insets != (0, 0, 0, 0) {
                    let sx = (lparam & 0xffff) as i16 as i32;
                    let sy = ((lparam >> 16) & 0xffff) as i16 as i32;
                    let (wx, wy, ww, wh) = get_window_rect(hwnd);
                    if !hit_test_insets(sx - wx, sy - wy, ww, wh, insets) {
                        return HTTRANSPARENT as LRESULT;
                    }
                    return HTCLIENT as LRESULT;
                }
            }
        }
        WM_MOUSEMOVE => {
            if !state.tracking.get() {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tme);
                state.tracking.set(true);
            }
            let x = (lparam & 0xffff) as i16 as i32;
            let y = ((lparam >> 16) & 0xffff) as i16 as i32;
            dispatch(WindowInputEvent::Hover { x, y });
        }
        WM_MOUSELEAVE => {
            state.tracking.set(false);
            dispatch(WindowInputEvent::Leave);
        }
        WM_SETCURSOR => {
            if (lparam & 0xffff) == 1 {
                // HTCLIENT
                let id = match state.cursor.get() {
                    CursorKind::Arrow => IDC_ARROW,
                    CursorKind::Hand => IDC_HAND,
                    CursorKind::NotAllowed => IDC_NO,
                    CursorKind::Wait => IDC_WAIT,
                };
                SetCursor(LoadCursorW(0, id));
                return 1;
            }
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xffff) as i16 as i32;
            let y = ((lparam >> 16) & 0xffff) as i16 as i32;
            DRAG_REQUESTED.with(|requested| requested.set(false));
            dispatch(WindowInputEvent::LeftDown { x, y });
            if DRAG_REQUESTED.with(|requested| requested.replace(false)) && !state.destroyed.get() {
                // Run the OS move loop here and keep this press away from tao.
                let (sx, sy) = screen_cursor_pos().unwrap_or((0, 0));
                let point = ((sy as u16 as u32) << 16) | (sx as u16 as u32);
                ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, point as LPARAM);
                return 0;
            }
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xffff) as i16 as i32;
            let y = ((lparam >> 16) & 0xffff) as i16 as i32;
            dispatch(WindowInputEvent::LeftUp { x, y });
        }
        WM_RBUTTONUP => {
            let x = (lparam & 0xffff) as i16 as i32;
            let y = ((lparam >> 16) & 0xffff) as i16 as i32;
            dispatch(WindowInputEvent::RightUp { x, y });
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xffff) as i16;
            dispatch(WindowInputEvent::Wheel { delta });
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let key = match vk {
                k if k == VK_TAB => Some(KeyEvent::Tab {
                    shift: is_shift_pressed(),
                }),
                k if k == VK_RETURN => Some(KeyEvent::Enter),
                k if k == VK_SPACE => Some(KeyEvent::Space),
                k if k == VK_ESCAPE => Some(KeyEvent::Escape),
                k if k == VK_APPS => Some(KeyEvent::ContextMenu),
                k if k == VK_F10 && is_shift_pressed() => Some(KeyEvent::ContextMenu),
                k if k == VK_UP => Some(KeyEvent::Up),
                k if k == VK_DOWN => Some(KeyEvent::Down),
                k if k == windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_LEFT => {
                    Some(KeyEvent::Left)
                }
                k if k == windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_RIGHT => {
                    Some(KeyEvent::Right)
                }
                k if k == windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_HOME => {
                    Some(KeyEvent::Home)
                }
                k if k == windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_END => {
                    Some(KeyEvent::End)
                }
                k if k == VK_PRIOR => Some(KeyEvent::PageUp),
                k if k == VK_NEXT => Some(KeyEvent::PageDown),
                k if k == 0x53 && is_ctrl_pressed() => Some(KeyEvent::Save),
                _ => None,
            };
            if let Some(ev) = key {
                dispatch(WindowInputEvent::Key(ev));
                return 0;
            }
        }
        WM_EXITSIZEMOVE => {
            let (x, y, _, _) = get_window_rect(hwnd);
            dispatch(WindowInputEvent::DragEnded { x, y });
        }
        WM_ENTERIDLE if wparam == MSGF_MENU as WPARAM => {
            // The menu loop goes idle once it has painted the menu. The cursor is the menu's.
            (state.callback)(WindowInputEvent::MenuIdle);
        }
        WM_DPICHANGED => {
            let dpi = (wparam & 0xffff) as u16;
            let rect = *(lparam as *const RECT);
            dispatch(WindowInputEvent::DpiChanged {
                dpi,
                x: rect.left,
                y: rect.top,
            });
            return 0;
        }
        _ => {}
    }
    if state.destroyed.get() {
        return 0;
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU8;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SendMessageW,
    };

    #[test]
    fn subclass_keeps_callback_alive_through_nested_destruction() {
        let class: Vec<u16> = "STATIC".encode_utf16().chain([0]).collect();
        // A hidden built-in window owned by the test thread suffices for synchronous dispatch.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                1,
                1,
                0,
                0,
                0,
                ptr::null(),
            )
        };
        assert_ne!(hwnd, 0);

        let phase = Arc::new(AtomicU8::new(0));
        let callback_phase = Arc::clone(&phase);
        install_input_subclass(
            hwnd,
            MAIN_SUBCLASS_UID,
            Box::new(move |event| {
                match event {
                    WindowInputEvent::LeftDown { .. } => {
                        unsafe { SendMessageW(hwnd, WM_KEYDOWN, VK_SPACE.into(), 0) };
                        if callback_phase.load(Ordering::Relaxed) == 1 {
                            callback_phase.store(2, Ordering::Relaxed);
                        }
                    }
                    WindowInputEvent::Key(KeyEvent::Space) => {
                        let destroyed = unsafe { DestroyWindow(hwnd) } != 0;
                        callback_phase.store(u8::from(destroyed), Ordering::Relaxed);
                    }
                    _ => {}
                }
                CursorKind::Arrow
            }),
        )
        .unwrap();
        unsafe { SendMessageW(hwnd, WM_LBUTTONDOWN, 0, 0) };

        assert_eq!(phase.load(Ordering::Relaxed), 2);
        assert_eq!(Arc::strong_count(&phase), 1);
    }

    /// Counts what reaches the window below the input subclass: (WM_LBUTTONDOWN, WM_NCLBUTTONDOWN).
    unsafe extern "system" fn record_below(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uid: usize,
        ref_data: usize,
    ) -> LRESULT {
        let counts = &*(ref_data as *const [std::sync::atomic::AtomicU32; 2]);
        match msg {
            WM_LBUTTONDOWN => {
                counts[0].fetch_add(1, Ordering::Relaxed);
                0
            }
            // Recorded instead of letting DefWindowProc start a real move loop.
            WM_NCLBUTTONDOWN if wparam == HTCAPTION as WPARAM => {
                counts[1].fetch_add(1, Ordering::Relaxed);
                0
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }

    #[test]
    fn requested_drag_starts_the_move_and_keeps_the_press_from_the_window() {
        let class: Vec<u16> = "STATIC".encode_utf16().chain([0]).collect();
        for drag in [false, true] {
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    ptr::null(),
                    0,
                    0,
                    0,
                    1,
                    1,
                    0,
                    0,
                    0,
                    ptr::null(),
                )
            };
            assert_ne!(hwnd, 0);
            let counts = Box::leak(Box::new([
                std::sync::atomic::AtomicU32::new(0),
                std::sync::atomic::AtomicU32::new(0),
            ]));
            unsafe {
                SetWindowSubclass(
                    hwnd,
                    Some(record_below),
                    0x5150_00ff,
                    counts as *const _ as usize,
                )
            };
            install_input_subclass(
                hwnd,
                MAIN_SUBCLASS_UID,
                Box::new(move |event| {
                    if drag && matches!(event, WindowInputEvent::LeftDown { .. }) {
                        request_drag();
                    }
                    CursorKind::Arrow
                }),
            )
            .unwrap();
            unsafe { SendMessageW(hwnd, WM_LBUTTONDOWN, 0, 0) };
            let seen = (
                counts[0].load(Ordering::Relaxed),
                counts[1].load(Ordering::Relaxed),
            );
            assert_eq!(seen, if drag { (0, 1) } else { (1, 0) }, "drag={drag}");
            unsafe {
                RemoveWindowSubclass(hwnd, Some(record_below), 0x5150_00ff);
                DestroyWindow(hwnd);
            }
        }
    }

    #[test]
    fn hit_insets_pack_unpack_and_exclude_outer_shadow_margins() {
        let packed = pack_hit_insets(16, 10, 16, 24);
        assert_eq!(unpack_hit_insets(packed), (16, 10, 16, 24));

        // 344×174 card + (16, 10, 16, 24) shadow => 376×208 outer window
        let w = 376;
        let h = 208;
        let insets = (16, 10, 16, 24);

        // Card corners & interior => inside (HTCLIENT)
        assert!(hit_test_insets(16, 10, w, h, insets));
        assert!(hit_test_insets(359, 183, w, h, insets));
        assert!(hit_test_insets(180, 100, w, h, insets));

        // All 4 shadow margins => outside (HTTRANSPARENT)
        assert!(!hit_test_insets(15, 100, w, h, insets)); // left shadow
        assert!(!hit_test_insets(360, 100, w, h, insets)); // right shadow
        assert!(!hit_test_insets(180, 9, w, h, insets)); // top shadow
        assert!(!hit_test_insets(180, 184, w, h, insets)); // bottom shadow
        assert!(!hit_test_insets(0, 0, w, h, insets)); // top-left corner
        assert!(!hit_test_insets(375, 207, w, h, insets)); // bottom-right corner
    }
}
