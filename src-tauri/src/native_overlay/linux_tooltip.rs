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
use crate::native_overlay::tooltip::{PendingTooltip, TooltipScheduler};
use gtk::prelude::*;
use std::cell::RefCell;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use tiny_skia::Pixmap;

struct TooltipGtkHost {
    window: gtk::Window,
    presenter: CairoPresenter,
}

thread_local! {
    static TOOLTIP_GTK_HOST: RefCell<Option<TooltipGtkHost>> = const { RefCell::new(None) };
}

pub struct LinuxNativeTooltip {
    scheduler: TooltipScheduler,
    visible: bool,
}

impl Default for LinuxNativeTooltip {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxNativeTooltip {
    pub fn new() -> Self {
        Self {
            scheduler: TooltipScheduler::new(),
            visible: false,
        }
    }

    pub fn generation_counter(&self) -> Arc<AtomicU64> {
        self.scheduler.generation_counter()
    }

    /// Schedules a tooltip after `HOVER_DELAY_MS`. Returns `(expected_gen, should_hide_existing)`.
    pub fn schedule(
        &mut self,
        key: String,
        target_rect: LogicalRect,
        text: String,
    ) -> Option<(u64, bool)> {
        let gen = self.scheduler.schedule(key, target_rect, text)?;
        let should_hide = self.visible;
        self.visible = false;
        Some((gen, should_hide))
    }

    /// Cancels any pending hover timer. Returns `true` if a visible tooltip should be hidden.
    pub fn cancel(&mut self) -> bool {
        self.scheduler.cancel();
        let was_visible = self.visible;
        self.visible = false;
        was_visible
    }

    pub fn take_ready_if_current(&mut self, gen: u64) -> Option<PendingTooltip> {
        self.scheduler.take_ready_if_current(gen)
    }

    pub fn mark_shown(&mut self, key: String) {
        self.scheduler.mark_active(key);
        self.visible = true;
    }

    pub fn spawn_delay<F>(generation: Arc<AtomicU64>, expected_gen: u64, on_ready: F)
    where
        F: FnOnce() + Send + 'static,
    {
        TooltipScheduler::spawn_delay(generation, expected_gen, on_ready);
    }
}

/// Hides the GTK tooltip window and releases its Cairo surface immediately.
pub fn hide_tooltip_gtk() {
    TOOLTIP_GTK_HOST.with(|cell| {
        if let Some(ref mut host) = *cell.borrow_mut() {
            host.presenter.release_surface();
            host.window.hide();
        }
    });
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

    TOOLTIP_GTK_HOST.with(|cell| {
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

        if let Some(ref mut host) = *borrow {
            host.presenter.widget().set_size_request(lw_i32, lh_i32);
            host.window.set_size_request(lw_i32, lh_i32);
            host.window.resize(lw_i32, lh_i32);
            let _ = host.presenter.present(pixmap, scale, 255);

            if is_wayland_display() {
                host.window.hide();
                host.window.realize();
                apply_empty_input_shape(&host.window);
                if let Some(gdk_win) = host.window.window() {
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
                host.window.show();
            } else {
                let lx = (f64::from(x11_screen_pos.0) / scale.max(1.0)).round() as i32;
                let ly = (f64::from(x11_screen_pos.1) / scale.max(1.0)).round() as i32;
                host.window.move_(lx, ly);
                host.window.show();
                apply_empty_input_shape(&host.window);
            }
        }
    });
}
