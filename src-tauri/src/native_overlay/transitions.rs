//! CSS `ease` micro-transition state machine for the native overlay.
//!
//! Mirrors the four interactive CSS transitions in `src/App.css`:
//! - `.more-menu-button`, `.icon-button`: `120ms ease` (`color`, `background`, `opacity`)
//! - `.provider-chip`: `120ms ease` (`background`, `color`)
//! - `.peek-toggle`: `120ms ease` (`color`, `background`)
//! - `.peek-toggle svg`: `140ms ease` (`transform: rotate(180deg)`)
//!
//! Transitions are purely demand-driven: once every active entry reaches its duration,
//! `sample_and_prune` removes it and `is_active()` returns `false` so the caller can stop
//! its frame timer completely (0% idle CPU).

#![allow(dead_code)]

use crate::usage::ProviderId;
use std::collections::HashMap;
use std::time::Instant;

pub const DURATION_CONTROL_MS: f32 = 120.0;
pub const DURATION_CHEVRON_MS: f32 = 140.0;
pub const DURATION_REFRESH_PULSE_MS: f32 = 750.0;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum TransitionKey {
    MoreMenuOpacity,
    MoreMenuHover,
    MoreMenuPress,
    RefreshPulse,
    ChipActive(ProviderId),
    ChipHover(ProviderId),
    PeekHighlight(String),
    PeekRotation(String),
}

#[derive(Clone, Copy, Debug)]
struct ActiveTransition {
    from: f32,
    to: f32,
    started_at: Instant,
    duration_ms: f32,
}

impl ActiveTransition {
    fn evaluate(&self, now: Instant) -> (f32, bool) {
        let elapsed_ms = now.saturating_duration_since(self.started_at).as_secs_f32() * 1000.0;
        if elapsed_ms >= self.duration_ms || self.duration_ms <= 0.0 {
            (self.to, true)
        } else {
            let p = css_ease((elapsed_ms / self.duration_ms).clamp(0.0, 1.0));
            (self.from + (self.to - self.from) * p, false)
        }
    }
}

/// Evaluates CSS `ease` (`cubic-bezier(0.25, 0.1, 0.25, 1.0)`) for normalized progress `x` in `0..=1`.
pub fn css_ease(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    // Cubic Bézier with P0=(0,0), P1=(0.25, 0.1), P2=(0.25, 1.0), P3=(1,1).
    // Solve B_x(t) = x via Newton-Raphson with bisection fallback.
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    let mut t = x;
    for _ in 0..8 {
        let u = 1.0 - t;
        let bx = 3.0 * u * u * t * 0.25 + 3.0 * u * t * t * 0.25 + t * t * t;
        let err = bx - x;
        if err.abs() < 1e-5 {
            break;
        }
        if err < 0.0 {
            lo = t;
        } else {
            hi = t;
        }
        let dbx = 0.75 * u * u + 2.25 * t * t;
        if dbx.abs() > 1e-5 {
            let next = t - err / dbx;
            t = if next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
        } else {
            t = 0.5 * (lo + hi);
        }
    }
    let u = 1.0 - t;
    (3.0 * u * u * t * 0.1 + 3.0 * u * t * t * 1.0 + t * t * t).clamp(0.0, 1.0)
}

/// Linearly interpolates two RGBA8 colors by `t` in `0..=1`.
pub fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        (f32::from(a[0]) + (f32::from(b[0]) - f32::from(a[0])) * t).round() as u8,
        (f32::from(a[1]) + (f32::from(b[1]) - f32::from(a[1])) * t).round() as u8,
        (f32::from(a[2]) + (f32::from(b[2]) - f32::from(a[2])) * t).round() as u8,
        (f32::from(a[3]) + (f32::from(b[3]) - f32::from(a[3])) * t).round() as u8,
    ]
}

/// Snapshot of evaluated transition channels passed into `OverlayPainter`.
/// When empty (e.g. static contract tests or before first interaction), the painter falls back
/// seamlessly to instantaneous boolean targets (`0.0` or `1.0`).
#[derive(Clone, Debug, Default)]
pub struct TransitionValues {
    pub more_menu_opacity: Option<f32>,
    pub more_menu_hover: Option<f32>,
    pub more_menu_press: Option<f32>,
    pub refresh_pulse: Option<f32>,
    pub chip_active: HashMap<ProviderId, f32>,
    pub chip_hover: HashMap<ProviderId, f32>,
    pub peek_highlight: HashMap<String, f32>,
    pub peek_rotation: HashMap<String, f32>,
}

/// Tracks settled and in-flight micro-transitions.
#[derive(Debug, Default)]
pub struct TransitionTracker {
    settled: HashMap<TransitionKey, f32>,
    active: HashMap<TransitionKey, ActiveTransition>,
}

impl TransitionTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets all tracked state (used when switching overlay size so controls snap cleanly).
    pub fn reset(&mut self) {
        self.settled.clear();
        self.active.clear();
    }

    pub fn is_active(&self) -> bool {
        !self.active.is_empty()
    }

    /// Sets the target value for `key`.
    /// - On first observation (no prior entry), snaps immediately to `target` without animating.
    /// - If the target changes mid-flight, reverses smoothly from the current interpolated value.
    ///
    /// Returns `true` if a new animation was started or updated.
    pub fn set_target(
        &mut self,
        key: TransitionKey,
        target: f32,
        duration_ms: f32,
        now: Instant,
    ) -> bool {
        let current = if let Some(anim) = self.active.get(&key) {
            if (anim.to - target).abs() < 1e-4 {
                return false;
            }
            let (val, _) = anim.evaluate(now);
            Some(val)
        } else {
            self.settled.get(&key).copied()
        };

        let Some(cur) = current else {
            self.settled.insert(key, target);
            return false;
        };

        if (cur - target).abs() < 1e-4 {
            self.active.remove(&key);
            self.settled.insert(key, target);
            return false;
        }

        self.active.insert(
            key,
            ActiveTransition {
                from: cur,
                to: target,
                started_at: now,
                duration_ms,
            },
        );
        true
    }

    /// Starts a one-shot pulse from `1.0` down to `0.0` over `duration_ms`.
    pub fn trigger_pulse(&mut self, key: TransitionKey, duration_ms: f32, now: Instant) {
        self.active.insert(
            key,
            ActiveTransition {
                from: 1.0,
                to: 0.0,
                started_at: now,
                duration_ms,
            },
        );
    }

    /// Evaluates all channels at `now`, prunes finished transitions into `settled`, and returns
    /// `(snapshot, still_active)`.
    pub fn sample_and_prune(&mut self, now: Instant) -> (TransitionValues, bool) {
        let mut finished = Vec::new();
        let mut out = TransitionValues::default();

        for (key, &val) in &self.settled {
            if !self.active.contains_key(key) {
                store_value(&mut out, key, val);
            }
        }

        for (key, anim) in &self.active {
            let (val, done) = anim.evaluate(now);
            store_value(&mut out, key, val);
            if done {
                finished.push((key.clone(), anim.to));
            }
        }

        for (key, final_val) in finished {
            self.active.remove(&key);
            self.settled.insert(key, final_val);
        }

        (out, !self.active.is_empty())
    }
}

fn store_value(out: &mut TransitionValues, key: &TransitionKey, val: f32) {
    match key {
        TransitionKey::MoreMenuOpacity => out.more_menu_opacity = Some(val),
        TransitionKey::MoreMenuHover => out.more_menu_hover = Some(val),
        TransitionKey::MoreMenuPress => out.more_menu_press = Some(val),
        TransitionKey::RefreshPulse => out.refresh_pulse = Some(val),
        TransitionKey::ChipActive(p) => {
            out.chip_active.insert(*p, val);
        }
        TransitionKey::ChipHover(p) => {
            out.chip_hover.insert(*p, val);
        }
        TransitionKey::PeekHighlight(id) => {
            out.peek_highlight.insert(id.clone(), val);
        }
        TransitionKey::PeekRotation(id) => {
            out.peek_rotation.insert(id.clone(), val);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn css_ease_matches_bezier_endpoints_and_monotonic_curve() {
        assert_eq!(css_ease(0.0), 0.0);
        assert_eq!(css_ease(1.0), 1.0);
        let mid = css_ease(0.5);
        // CSS cubic-bezier(0.25, 0.1, 0.25, 1.0) at x=0.5 is ~0.8024.
        assert!(
            (mid - 0.8024).abs() < 0.02,
            "expected CSS ease(0.5) ~= 0.8024, got {mid}"
        );
        let mut prev = 0.0;
        for step in 1..=20 {
            let v = css_ease(step as f32 / 20.0);
            assert!(v >= prev, "ease must be monotonic: {v} < {prev}");
            prev = v;
        }
    }

    #[test]
    fn first_observation_snaps_without_activating_timer() {
        let mut tr = TransitionTracker::new();
        let t0 = Instant::now();
        assert!(!tr.set_target(TransitionKey::MoreMenuHover, 0.0, DURATION_CONTROL_MS, t0));
        assert!(!tr.is_active());
        let (vals, active) = tr.sample_and_prune(t0);
        assert!(!active);
        assert_eq!(vals.more_menu_hover, Some(0.0));
    }

    #[test]
    fn transitions_interpolate_reverse_mid_flight_and_settle_to_idle() {
        let mut tr = TransitionTracker::new();
        let t0 = Instant::now();
        let key = TransitionKey::PeekRotation("codex:5h".to_string());

        // Baseline 0.0 settled
        tr.set_target(key.clone(), 0.0, DURATION_CHEVRON_MS, t0);
        // Expand -> 1.0 over 140ms
        assert!(tr.set_target(key.clone(), 1.0, DURATION_CHEVRON_MS, t0));
        assert!(tr.is_active());

        // Mid-flight at 70ms (50%): CSS ease(0.5) ~= 0.802
        let t_mid = t0 + Duration::from_millis(70);
        let (vals_mid, still_mid) = tr.sample_and_prune(t_mid);
        assert!(still_mid);
        let mid_v = vals_mid.peek_rotation["codex:5h"];
        assert!(mid_v > 0.7 && mid_v < 0.9, "unexpected mid value {mid_v}");

        // Mid-flight reversal back to 0.0 starts smoothly from mid_v (no jump!)
        assert!(tr.set_target(key.clone(), 0.0, DURATION_CHEVRON_MS, t_mid));
        let (vals_rev_start, _) = tr.sample_and_prune(t_mid);
        assert!((vals_rev_start.peek_rotation["codex:5h"] - mid_v).abs() < 1e-4);

        // After 140ms from reversal, transitions settle and tracker becomes completely idle
        let t_done = t_mid + Duration::from_millis(145);
        let (vals_done, still_done) = tr.sample_and_prune(t_done);
        assert!(!still_done);
        assert!(!tr.is_active());
        assert_eq!(vals_done.peek_rotation["codex:5h"], 0.0);
    }
}
