//! Deterministic logical-pixel geometry, hit testing, focus order, input event types,
//! and popover lane anchors shared by the native overlay and lane popover.

#![cfg(any(windows, target_os = "linux"))]
#![allow(dead_code)]

use crate::usage::ProviderId;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CursorKind {
    Arrow,
    Hand,
    NotAllowed,
    Wait,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyEvent {
    Tab { shift: bool },
    Enter,
    Space,
    Escape,
    ContextMenu,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
}

#[derive(Clone, Copy, Debug)]
pub enum WindowInputEvent {
    Hover { x: i32, y: i32 },
    Leave,
    LeftDown { x: i32, y: i32 },
    LeftUp { x: i32, y: i32 },
    RightUp { x: i32, y: i32 },
    Wheel { delta: i16 },
    Key(KeyEvent),
    DragEnded { x: i32, y: i32 },
    DpiChanged { dpi: u16, x: i32, y: i32 },
    MenuIdle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl LogicalRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ControlId {
    Settings(crate::native_settings::Target),
    MoreMenu,
    OpenSettings,
    ProviderChip(ProviderId),
    PeekToggle(String),
    ConsentGrant(ProviderId),
    CliChoose(ProviderId),
    CliAuto(ProviderId),
    PopoverLegend,
    PopoverWeeklyPlan,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InteractiveRegion {
    pub id: ControlId,
    pub rect: LogicalRect,
    pub cursor: CursorKind,
    pub enabled: bool,
    pub focusable: bool,
    pub tooltip: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TooltipRegion {
    pub key: String,
    pub rect: LogicalRect,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct OverlayHitMap {
    pub controls: Vec<InteractiveRegion>,
    pub tooltips: Vec<TooltipRegion>,
    /// Client-area logical `(top, bottom)` of each visible Large window lane, keyed by `window_id`.
    pub lane_anchors: HashMap<String, (f64, f64)>,
    /// Logical scroll viewport rect for Large mode body (used to restrict wheel scrolling).
    pub scroll_viewport: Option<LogicalRect>,
    pub max_scroll_y: f32,
}

impl OverlayHitMap {
    pub fn clear(&mut self) {
        self.controls.clear();
        self.tooltips.clear();
        self.lane_anchors.clear();
        self.scroll_viewport = None;
        self.max_scroll_y = 0.0;
    }

    pub fn push_control(&mut self, region: InteractiveRegion) {
        self.controls.push(region);
    }

    pub fn push_tooltip(&mut self, key: impl Into<String>, rect: LogicalRect, text: String) {
        if text.is_empty() {
            return;
        }
        self.tooltips.push(TooltipRegion {
            key: key.into(),
            rect,
            text,
        });
    }

    /// Top-most interactive control at `(lx, ly)` (last pushed wins, matching paint order).
    pub fn hit_control(&self, lx: f32, ly: f32) -> Option<&InteractiveRegion> {
        self.controls.iter().rev().find(|c| c.rect.contains(lx, ly))
    }

    /// Tooltip text at `(lx, ly)`: checks interactive controls first, then passive tooltip regions.
    pub fn hit_tooltip(&self, lx: f32, ly: f32) -> Option<(String, LogicalRect, String)> {
        if let Some(ctrl) = self.hit_control(lx, ly) {
            if let Some(ref tip) = ctrl.tooltip {
                return Some((format!("{:?}", ctrl.id), ctrl.rect, tip.clone()));
            }
        }
        self.tooltips
            .iter()
            .rev()
            .find(|t| t.rect.contains(lx, ly))
            .map(|t| (t.key.clone(), t.rect, t.text.clone()))
    }

    pub fn focusable_ids(&self) -> Vec<ControlId> {
        self.controls
            .iter()
            .filter(|c| c.focusable)
            .map(|c| c.id.clone())
            .collect()
    }

    pub fn control_rect(&self, id: &ControlId) -> Option<LogicalRect> {
        self.controls.iter().find(|c| &c.id == id).map(|c| c.rect)
    }

    pub fn next_focus(&self, current: Option<&ControlId>, reverse: bool) -> Option<ControlId> {
        let list = self.focusable_ids();
        if list.is_empty() {
            return None;
        }
        match current.and_then(|cur| list.iter().position(|id| id == cur)) {
            None => {
                if reverse {
                    list.last().cloned()
                } else {
                    list.first().cloned()
                }
            }
            Some(idx) => {
                let next = if reverse {
                    if idx == 0 {
                        list.len() - 1
                    } else {
                        idx - 1
                    }
                } else {
                    (idx + 1) % list.len()
                };
                list.get(next).cloned()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_cycles_forward_and_backward() {
        let mut map = OverlayHitMap::default();
        map.push_control(InteractiveRegion {
            id: ControlId::ProviderChip(ProviderId::Codex),
            rect: LogicalRect::new(0.0, 0.0, 26.0, 22.0),
            cursor: CursorKind::Hand,
            enabled: true,
            focusable: true,
            tooltip: None,
        });
        map.push_control(InteractiveRegion {
            id: ControlId::MoreMenu,
            rect: LogicalRect::new(326.0, 6.0, 28.0, 28.0),
            cursor: CursorKind::Hand,
            enabled: true,
            focusable: true,
            tooltip: None,
        });
        assert_eq!(
            map.next_focus(None, false),
            Some(ControlId::ProviderChip(ProviderId::Codex))
        );
        assert_eq!(
            map.next_focus(Some(&ControlId::ProviderChip(ProviderId::Codex)), false),
            Some(ControlId::MoreMenu)
        );
        assert_eq!(
            map.next_focus(Some(&ControlId::MoreMenu), false),
            Some(ControlId::ProviderChip(ProviderId::Codex))
        );
        assert_eq!(
            map.next_focus(Some(&ControlId::ProviderChip(ProviderId::Codex)), true),
            Some(ControlId::MoreMenu)
        );
    }
}
