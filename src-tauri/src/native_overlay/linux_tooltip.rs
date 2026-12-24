//! Linux delayed reusable GTK3 tooltip window (100% click-through).
//!
//! Uses `TooltipScheduler` and `position_tooltip` from `tooltip.rs`.
//! On Wayland, positions relative to the main overlay via `gdk_window_move_to_rect`;
//! on X11, positions via screen work-area clamped coordinates.

#![cfg(target_os = "linux")]

use crate::native_overlay::gtk_presenter::{
    apply_empty_input_shape, configure_transparent_gtk_window, is_wayland_display, CairoPresenter,
};
use crate::native_overlay::layout::LogicalRect;
use gtk::prelude::*;
use std::cell::RefCell;
use tiny_skia::Pixmap;

struct TooltipGtkHost {
    window: gtk::Window,
    presenter: CairoPresenter,
}

thread_local! {
    static TOOLTIP_GTK_HOST: RefCell<Option<TooltipGtkHost>> = const { RefCell::new(None) };
}

/// Hides the GTK tooltip window and releases its Cairo surface immediately.
pub fn hide_tooltip_gtk() {
    let win = TOOLTIP_GTK_HOST.with(|cell| {
        cell.borrow_mut().as_mut().map(|host| {
            host.presenter.release_surface();
            host.window.clone()
        })
    });
    if let Some(win) = win {
        win.hide();
    }
}

/// Lazily creates (on first display) and presents the tooltip window anchored to `target_rect`.
#[allow(clippy::too_many_arguments)]
pub fn show_tooltip_gtk(
    parent: &gtk::ApplicationWindow,
    pixmap: &Pixmap,
    lw: f32,
    lh: f32,
    scale: f64,
    target_rect: LogicalRect,
    x11_screen_pos: (i32, i32),
) {
    let lw_i32 = lw.round().max(1.0) as i32;
    let lh_i32 = lh.round().max(1.0) as i32;

    let win = TOOLTIP_GTK_HOST.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            let win = gtk::Window::new(gtk::WindowType::Popup);
            win.set_title("QuotaPacer Tooltip");
            win.set_decorated(false);
            win.set_resizable(false);
            win.set_accept_focus(false);
            win.set_skip_taskbar_hint(true);
            win.set_skip_pager_hint(true);
            win.set_type_hint(gdk::WindowTypeHint::Tooltip);
            win.set_transient_for(Some(parent));
            configure_transparent_gtk_window(&win);

            let presenter = CairoPresenter::new();
            presenter.widget().set_can_focus(false);
            win.add(presenter.widget());
            presenter.widget().show();

            win.connect_realize(|w| {
                apply_empty_input_shape(w);
            });

            *borrow = Some(TooltipGtkHost {
                window: win,
                presenter,
            });
        }

        borrow.as_mut().map(|host| {
            host.presenter.widget().set_size_request(lw_i32, lh_i32);
            let _ = host.presenter.present(pixmap, scale, 255);
            host.window.clone()
        })
    });

    if let Some(win) = win {
        win.set_size_request(lw_i32, lh_i32);
        win.resize(lw_i32, lh_i32);
        if is_wayland_display() {
            win.hide();
            win.realize();
            apply_empty_input_shape(&win);
            if let Some(gdk_win) = win.window() {
                let anchor = gdk::Rectangle::new(
                    target_rect.x.round() as i32,
                    target_rect.y.round() as i32,
                    target_rect.w.round().max(1.0) as i32,
                    target_rect.h.round().max(1.0) as i32,
                );
                gdk_win.move_to_rect(
                    &anchor,
                    gdk::Gravity::North,
                    gdk::Gravity::South,
                    gdk::AnchorHints::FLIP_Y | gdk::AnchorHints::SLIDE_X,
                    0,
                    -6,
                );
            }
            win.show();
        } else {
            let lx = (f64::from(x11_screen_pos.0) / scale.max(1.0)).round() as i32;
            let ly = (f64::from(x11_screen_pos.1) / scale.max(1.0)).round() as i32;
            win.move_(lx, ly);
            win.show();
            apply_empty_input_shape(&win);
        }
    }
}
