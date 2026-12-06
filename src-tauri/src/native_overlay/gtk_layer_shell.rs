//! Optional runtime-loaded `libgtk-layer-shell.so.0` adapter for Wayland compositors
//! that support `zwlr_layer_shell_v1` (KDE KWin, Sway, Hyprland, etc.).
//!
//! Loaded strictly via `dlopen` so the binary has zero link-time dependency on
//! `libgtk-layer-shell` and runs cleanly on distributions where it is not installed.
//! On X11 and GNOME Mutter Wayland (`gtk_layer_is_supported() == 0`), this adapter
//! is a no-op and the window behaves identically to the standard GTK3 window.

#![cfg(target_os = "linux")]
#![allow(dead_code)]

use glib::translate::ToGlibPtr;
use gtk::prelude::*;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::OnceLock;

const LAYER_TOP: c_int = 2;
const EDGE_RIGHT: c_int = 1;
const EDGE_TOP: c_int = 2;
const KEYBOARD_MODE_ON_DEMAND: c_int = 2;

type FnIsSupported = unsafe extern "C" fn() -> c_int;
type FnInitForWindow = unsafe extern "C" fn(*mut c_void);
type FnSetLayer = unsafe extern "C" fn(*mut c_void, c_int);
type FnSetNamespace = unsafe extern "C" fn(*mut c_void, *const c_char);
type FnSetKeyboardMode = unsafe extern "C" fn(*mut c_void, c_int);
type FnSetAnchor = unsafe extern "C" fn(*mut c_void, c_int, c_int);
type FnSetMargin = unsafe extern "C" fn(*mut c_void, c_int, c_int);

struct LayerShellApi {
    is_supported: FnIsSupported,
    init_for_window: FnInitForWindow,
    set_layer: FnSetLayer,
    set_namespace: FnSetNamespace,
    set_keyboard_mode: Option<FnSetKeyboardMode>,
    set_anchor: FnSetAnchor,
    set_margin: FnSetMargin,
}

static LAYER_SHELL_API: OnceLock<Option<LayerShellApi>> = OnceLock::new();

fn load_api() -> Option<&'static LayerShellApi> {
    LAYER_SHELL_API
        .get_or_init(|| unsafe {
            let candidates: [&CStr; 2] = [c"libgtk-layer-shell.so.0", c"libgtk-layer-shell.so"];
            let mut handle = std::ptr::null_mut();
            for lib in candidates {
                handle = libc::dlopen(lib.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
                if !handle.is_null() {
                    break;
                }
            }
            if handle.is_null() {
                return None;
            }
            let sym = |name: &CStr| -> *mut c_void { libc::dlsym(handle, name.as_ptr()) };
            let is_supported = sym(c"gtk_layer_is_supported");
            let init_for_window = sym(c"gtk_layer_init_for_window");
            let set_layer = sym(c"gtk_layer_set_layer");
            let set_namespace = sym(c"gtk_layer_set_namespace");
            let set_keyboard_mode = sym(c"gtk_layer_set_keyboard_mode");
            let set_anchor = sym(c"gtk_layer_set_anchor");
            let set_margin = sym(c"gtk_layer_set_margin");
            if is_supported.is_null()
                || init_for_window.is_null()
                || set_layer.is_null()
                || set_namespace.is_null()
                || set_anchor.is_null()
                || set_margin.is_null()
            {
                return None;
            }
            Some(LayerShellApi {
                is_supported: std::mem::transmute::<*mut c_void, FnIsSupported>(is_supported),
                init_for_window: std::mem::transmute::<*mut c_void, FnInitForWindow>(
                    init_for_window,
                ),
                set_layer: std::mem::transmute::<*mut c_void, FnSetLayer>(set_layer),
                set_namespace: std::mem::transmute::<*mut c_void, FnSetNamespace>(set_namespace),
                set_keyboard_mode: if set_keyboard_mode.is_null() {
                    None
                } else {
                    Some(std::mem::transmute::<*mut c_void, FnSetKeyboardMode>(
                        set_keyboard_mode,
                    ))
                },
                set_anchor: std::mem::transmute::<*mut c_void, FnSetAnchor>(set_anchor),
                set_margin: std::mem::transmute::<*mut c_void, FnSetMargin>(set_margin),
            })
        })
        .as_ref()
}

/// Returns `true` when `libgtk-layer-shell` is dynamically loadable and the active compositor
/// advertises `zwlr_layer_shell_v1` (always `false` on X11 and GNOME Mutter).
pub fn is_supported() -> bool {
    if !crate::native_overlay::gtk_presenter::is_wayland_display() {
        return false;
    }
    if std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .is_some_and(|d| d.to_ascii_uppercase().contains("GNOME"))
    {
        return false;
    }
    load_api().is_some_and(|api| unsafe { (api.is_supported)() != 0 })
}

/// Initializes layer-shell positioning (`LAYER_TOP`, top-right anchored) on `window` before
/// it is realized/shown, when supported by the compositor. Returns `true` if activated.
pub fn try_attach_overlay(window: &gtk::ApplicationWindow) -> bool {
    if !is_supported() {
        return false;
    }
    let Some(api) = load_api() else {
        return false;
    };
    let raw_win: *mut gtk::ffi::GtkWindow = window.upcast_ref::<gtk::Window>().to_glib_none().0;
    let ptr = raw_win as *mut c_void;
    unsafe {
        (api.init_for_window)(ptr);
        (api.set_layer)(ptr, LAYER_TOP);
        (api.set_namespace)(ptr, c"quotapacer-overlay".as_ptr());
        if let Some(set_kb) = api.set_keyboard_mode {
            set_kb(ptr, KEYBOARD_MODE_ON_DEMAND);
        }
        (api.set_anchor)(ptr, EDGE_TOP, 1);
        (api.set_anchor)(ptr, EDGE_RIGHT, 1);
        (api.set_margin)(ptr, EDGE_TOP, 16);
        (api.set_margin)(ptr, EDGE_RIGHT, 16);
    }
    true
}
