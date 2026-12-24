//! Delayed native tooltip scheduler and geometry, plus the Windows layered tooltip host.

#![cfg_attr(not(windows), allow(dead_code))]

use crate::native_overlay::layout::LogicalRect;
#[cfg(windows)]
use crate::native_overlay::win_layered::{
    configure_tooltip_styles, extract_hwnd, set_window_owner, set_window_topmost_rect,
    LayeredPresenter,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
#[cfg(windows)]
use tauri::{AppHandle, Window};
#[cfg(windows)]
use tiny_skia::Pixmap;

#[cfg(windows)]
const TOOLTIP_WINDOW_LABEL: &str = "overlay-tooltip";
pub const HOVER_DELAY_MS: u64 = 400;

#[derive(Clone, Debug)]
pub struct PendingTooltip {
    pub key: String,
    pub target_rect: LogicalRect,
    pub text: String,
}

/// Pure generation-counted hover scheduler (no Tauri window dependency).
pub struct TooltipScheduler {
    generation: Arc<AtomicU64>,
    pending: Option<PendingTooltip>,
    active_key: Option<String>,
}

impl Default for TooltipScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl TooltipScheduler {
    pub fn new() -> Self {
        Self {
            generation: Arc::new(AtomicU64::new(0)),
            pending: None,
            active_key: None,
        }
    }

    pub fn generation_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.generation)
    }

    /// Returns `Some(expected_gen)` if a new hover delay should start; `None` if already pending/active.
    pub fn schedule(&mut self, key: String, target_rect: LogicalRect, text: String) -> Option<u64> {
        if text.is_empty() {
            return None;
        }
        if self.active_key.as_deref() == Some(key.as_str()) {
            return None;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.key == key && p.text == text)
        {
            return None;
        }
        self.active_key = None;
        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.pending = Some(PendingTooltip {
            key,
            target_rect,
            text,
        });
        Some(gen)
    }

    pub fn cancel(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.pending = None;
        self.active_key = None;
    }

    pub fn take_ready_if_current(&mut self, gen: u64) -> Option<PendingTooltip> {
        if self.generation.load(Ordering::SeqCst) != gen {
            return None;
        }
        self.pending.take()
    }

    pub fn mark_active(&mut self, key: String) {
        self.active_key = Some(key);
    }

    pub fn spawn_delay<F>(generation: Arc<AtomicU64>, expected_gen: u64, on_ready: F)
    where
        F: FnOnce() + Send + 'static,
    {
        std::thread::Builder::new()
            .name("overlay-tooltip-delay".to_string())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(HOVER_DELAY_MS));
                if generation.load(Ordering::SeqCst) == expected_gen {
                    on_ready();
                }
            })
            .ok();
    }
}

#[cfg(windows)]
struct TooltipWindow {
    window: Window,
    hwnd: isize,
    presenter: LayeredPresenter,
}

/// Hover scheduling plus whether the tooltip window is showing, for the Linux and macOS hosts.
#[cfg(not(windows))]
pub struct HoverTooltip {
    scheduler: TooltipScheduler,
    visible: bool,
}

#[cfg(not(windows))]
impl Default for HoverTooltip {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(windows))]
impl HoverTooltip {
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

#[cfg(windows)]
pub struct NativeTooltip {
    scheduler: TooltipScheduler,
    visible: bool,
    win: Option<TooltipWindow>,
}

#[cfg(windows)]
impl Default for NativeTooltip {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(windows)]
impl NativeTooltip {
    pub fn new() -> Self {
        Self {
            scheduler: TooltipScheduler::new(),
            visible: false,
            win: None,
        }
    }

    pub fn generation_counter(&self) -> Arc<AtomicU64> {
        self.scheduler.generation_counter()
    }

    /// Schedules a tooltip after `HOVER_DELAY_MS`. If the same `key` is already pending or visible,
    /// returns `None` so moving inside the same control never resets the timer or flickers.
    pub fn schedule(
        &mut self,
        key: String,
        target_rect: LogicalRect,
        text: String,
    ) -> Option<(u64, Option<Window>)> {
        let gen = self.scheduler.schedule(key, target_rect, text)?;
        let hide_window = self.prepare_hide();
        Some((gen, hide_window))
    }

    /// Cancels any pending hover timer and prepares to hide the tooltip window if currently visible.
    /// Returns the `Window` to hide OUTSIDE the mutex lock.
    pub fn cancel_and_take_hide(&mut self) -> Option<Window> {
        self.scheduler.cancel();
        self.prepare_hide()
    }

    fn prepare_hide(&mut self) -> Option<Window> {
        if !self.visible {
            return None;
        }
        self.visible = false;
        if let Some(ref mut w) = self.win {
            w.presenter.release_surface();
            return Some(w.window.clone());
        }
        None
    }

    /// Checks whether `gen` is still current and returns the pending tooltip payload.
    pub fn take_ready_if_current(&mut self, gen: u64) -> Option<PendingTooltip> {
        self.scheduler.take_ready_if_current(gen)
    }

    /// Ensures the tooltip window exists and returns `(window, hwnd)` so the caller can
    /// position & show it outside the lock before calling `present_pixmap`.
    pub fn ensure_window(
        &mut self,
        app: &AppHandle,
        owner_hwnd: isize,
        key: String,
    ) -> Result<(Window, isize), String> {
        if self.win.is_none() {
            let window = Window::builder(app, TOOLTIP_WINDOW_LABEL)
                .title("QuotaPacer Tooltip")
                .inner_size(120.0, 28.0)
                .decorations(false)
                .transparent(true)
                .always_on_top(true)
                .skip_taskbar(true)
                .minimizable(false)
                .resizable(false)
                .shadow(false)
                .visible(false)
                // tao then shows it with SW_SHOWNOACTIVATE. SW_SHOW activated the tooltip even
                // with WS_EX_NOACTIVATE, so hiding it handed activation back to the overlay,
                // which delayed a right click's menu by about 5ms.
                .focused(false)
                .focusable(false)
                .build()
                .map_err(|e| format!("failed to build tooltip window: {e}"))?;
            let hwnd = extract_hwnd(&window)?;
            set_window_owner(hwnd, owner_hwnd);
            configure_tooltip_styles(hwnd);
            self.win = Some(TooltipWindow {
                window,
                hwnd,
                presenter: LayeredPresenter::new(hwnd),
            });
        }
        let w = self.win.as_ref().expect("tooltip window initialized");
        self.scheduler.mark_active(key);
        self.visible = true;
        Ok((w.window.clone(), w.hwnd))
    }

    /// Presents `pixmap` onto the already-shown tooltip window.
    pub fn present_pixmap(&mut self, pixmap: &Pixmap) -> Result<(), String> {
        if !self.visible {
            return Ok(());
        }
        if let Some(ref mut w) = self.win {
            w.presenter
                .present(pixmap, 255)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn spawn_delay<F>(generation: Arc<AtomicU64>, expected_gen: u64, on_ready: F)
    where
        F: FnOnce() + Send + 'static,
    {
        TooltipScheduler::spawn_delay(generation, expected_gen, on_ready);
    }
}

/// Computes physical screen `(x, y)` for a tooltip anchored above (or below) `target_rect`
/// in client logical coordinates of the main overlay window, clamped to `work_area`.
pub fn position_tooltip(
    owner_screen_x: i32,
    owner_screen_y: i32,
    target_rect: LogicalRect,
    scale: f64,
    tip_phys_w: i32,
    tip_phys_h: i32,
    work_area: Option<(i32, i32, i32, i32)>,
) -> (i32, i32) {
    let gap = (6.0 * scale).round() as i32;
    let margin = (6.0 * scale).round() as i32;
    let target_cx =
        owner_screen_x + (f64::from(target_rect.x + target_rect.w * 0.5) * scale).round() as i32;
    let target_top = owner_screen_y + (f64::from(target_rect.y) * scale).round() as i32;
    let target_bottom = owner_screen_y + (f64::from(target_rect.bottom()) * scale).round() as i32;

    let mut x = target_cx - tip_phys_w / 2;
    let mut y = target_top - tip_phys_h - gap;

    if let Some((wa_x, wa_y, wa_w, wa_h)) = work_area {
        if y < wa_y + margin {
            y = target_bottom + gap;
        }
        let max_x = (wa_x + wa_w - tip_phys_w - margin).max(wa_x + margin);
        let max_y = (wa_y + wa_h - tip_phys_h - margin).max(wa_y + margin);
        x = x.clamp(wa_x + margin, max_x);
        y = y.clamp(wa_y + margin, max_y);
    }

    (x, y)
}

/// Shows and places the prepared tooltip window without taking focus.
#[cfg(windows)]
pub fn reveal_tooltip_window(
    window: &Window,
    hwnd: isize,
    x: i32,
    y: i32,
    phys_w: i32,
    phys_h: i32,
) {
    set_window_topmost_rect(hwnd, x, y, phys_w, phys_h);
    let _ = window.show();
    configure_tooltip_styles(hwnd);
    set_window_topmost_rect(hwnd, x, y, phys_w, phys_h);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_flips_below_near_top_and_clamps_on_negative_monitor() {
        // Negative-X 2.0x monitor (like DISPLAY3: -3000..0, 0..1920)
        let work_area = Some((-3000, 0, 3000, 1920));
        // Near top edge of monitor -> flips below target
        let (x, y) = position_tooltip(
            -2990,
            4,
            LogicalRect::new(0.0, 0.0, 26.0, 22.0),
            2.0,
            240,
            48,
            work_area,
        );
        assert_eq!(x, -2988); // clamped to wa_x + margin (-3000 + 12)
        assert_eq!(y, 4 + 44 + 12); // target_bottom + gap

        // Enough room above -> placed above target
        let (x2, y2) = position_tooltip(
            -1500,
            500,
            LogicalRect::new(100.0, 40.0, 40.0, 20.0),
            2.0,
            200,
            40,
            work_area,
        );
        assert_eq!(x2, -1500 + 240 - 100);
        assert_eq!(y2, 500 + 80 - 40 - 12);
    }

    #[test]
    fn schedule_deduplicates_same_key_and_cancel_bumps_generation() {
        let mut tip = TooltipScheduler::new();
        let r = LogicalRect::new(10.0, 10.0, 20.0, 20.0);
        let first = tip.schedule("chip:codex".into(), r, "Codex".into());
        assert!(first.is_some());
        let gen1 = first.unwrap();
        // Moving within the same control should not reschedule.
        assert!(tip
            .schedule("chip:codex".into(), r, "Codex".into())
            .is_none());
        // Canceling invalidates gen1.
        tip.cancel();
        assert!(tip.take_ready_if_current(gen1).is_none());
    }
}
