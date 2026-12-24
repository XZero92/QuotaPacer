//! macOS tooltip panel (100% click-through), positioned by `position_tooltip`.

#![cfg(target_os = "macos")]

use crate::native_overlay::mac_surface::{set_window_rect, SurfacePanel, SurfaceView};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::NSWindow;
use std::cell::RefCell;
use tiny_skia::Pixmap;

#[derive(Clone)]
struct TooltipHost {
    panel: Retained<SurfacePanel>,
    view: Retained<SurfaceView>,
}

thread_local! {
    static TOOLTIP_HOST: RefCell<Option<TooltipHost>> = const { RefCell::new(None) };
}

/// Hides the tooltip and frees its frame.
pub fn hide_tooltip_panel() {
    if let Some(host) = TOOLTIP_HOST.with(|cell| cell.borrow().clone()) {
        host.panel.orderOut(None);
        host.view.release_image();
    }
}

/// Creates the panel on first use and shows `pixmap` at a physical top-left screen position.
pub fn show_tooltip_panel(
    owner: &NSWindow,
    pixmap: &Pixmap,
    position: (i32, i32),
    size: (f64, f64),
    scale: f64,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let existing = TOOLTIP_HOST.with(|cell| cell.borrow().clone());
    let Some(host) = existing.or_else(|| create(mtm)) else {
        return;
    };
    set_window_rect(&host.panel, position, size, scale, mtm);
    if let Err(error) = host.view.present(pixmap) {
        eprintln!("[QuotaPacer] tooltip presentation failed: {error}");
        return;
    }
    // Above the overlay and its popover, which share the owner's level.
    host.panel.setLevel(owner.level() + 1);
    host.view.displayIfNeeded();
    host.panel.orderFrontRegardless();
}

fn create(mtm: MainThreadMarker) -> Option<TooltipHost> {
    let panel = SurfacePanel::new(mtm, false);
    panel.setIgnoresMouseEvents(true);
    let view = SurfaceView::install(&*panel.contentView()?, mtm);
    let host = TooltipHost { panel, view };
    TOOLTIP_HOST.with(|cell| *cell.borrow_mut() = Some(host.clone()));
    Some(host)
}
