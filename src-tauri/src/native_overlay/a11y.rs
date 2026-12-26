//! Platform-independent AccessKit accessibility tree builders and stable control ID tracking,
//! plus the Windows UI Automation (`accesskit_windows::SubclassingAdapter`) host bridge.

#![cfg_attr(not(windows), allow(dead_code))]

use crate::native_overlay::layout::{ControlId, LogicalRect, OverlayHitMap};
use crate::native_overlay::painter::popover_shadow_insets_px;
use crate::overlay_model::{
    LaneDrawerModel, LargeOverlayModel, LargeRowModel, MiddleOverlayModel, SmallActionKind,
    SmallOverlayModel,
};
use accesskit::{
    Action, ActionData, Live, Node, NodeId, Rect, Role, Toggled, TreeId, TreeInfo, TreeUpdate,
};
#[cfg(not(target_os = "linux"))]
use accesskit::{ActionHandler, ActionRequest, ActivationHandler};
#[cfg(windows)]
use accesskit_windows::{SubclassingAdapter, HWND};
use std::collections::HashMap;
#[cfg(windows)]
use std::ffi::c_void;
use std::sync::Arc;
#[cfg(not(target_os = "linux"))]
use std::sync::Mutex;

pub const ROOT_NODE_ID: NodeId = NodeId(1);

#[derive(Clone, Debug)]
pub struct A11yTreeSnapshot {
    pub tree: TreeUpdate,
    pub control_map: HashMap<NodeId, ControlId>,
}

pub type A11yControlActionCallback = Arc<dyn Fn(Action, ControlId) + Send + Sync>;
pub type A11yActionWithData = Arc<dyn Fn(Action, ControlId, Option<ActionData>) + Send + Sync>;

#[cfg(not(target_os = "linux"))]
pub(crate) struct SharedActivation {
    pub(crate) latest_tree: Arc<Mutex<TreeUpdate>>,
}

#[cfg(not(target_os = "linux"))]
impl ActivationHandler for SharedActivation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.latest_tree.lock().ok().map(|guard| guard.clone())
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) struct SharedActionHandler {
    pub(crate) control_map: Arc<Mutex<HashMap<NodeId, ControlId>>>,
    pub(crate) on_action: A11yActionWithData,
}

#[cfg(not(target_os = "linux"))]
impl ActionHandler for SharedActionHandler {
    fn do_action(&mut self, request: ActionRequest) {
        let ctrl = self
            .control_map
            .lock()
            .ok()
            .and_then(|map| map.get(&request.target_node).cloned());
        if let Some(id) = ctrl {
            (self.on_action)(request.action, id, request.data);
        }
    }
}

#[cfg(windows)]
pub struct WindowA11y {
    adapter: SubclassingAdapter,
    latest_tree: Arc<Mutex<TreeUpdate>>,
    control_map: Arc<Mutex<HashMap<NodeId, ControlId>>>,
    control_node_ids: ControlNodeIds,
}

// SAFETY: All AccessKit updates are dispatched exclusively on the main UI thread.
#[cfg(windows)]
unsafe impl Send for WindowA11y {}

#[cfg(windows)]
impl WindowA11y {
    pub fn attach(
        hwnd: isize,
        initial_title: &str,
        width_px: f64,
        height_px: f64,
        on_action: A11yControlActionCallback,
    ) -> Self {
        Self::attach_with_data(
            hwnd,
            initial_title,
            width_px,
            height_px,
            Arc::new(move |action, control, _| on_action(action, control)),
        )
    }

    pub fn attach_with_data(
        hwnd: isize,
        initial_title: &str,
        width_px: f64,
        height_px: f64,
        on_action: A11yActionWithData,
    ) -> Self {
        let initial = minimal_tree(initial_title, width_px, height_px);
        let latest_tree = Arc::new(Mutex::new(initial));
        let control_map = Arc::new(Mutex::new(HashMap::new()));
        let adapter = SubclassingAdapter::new(
            HWND(hwnd as *mut c_void),
            SharedActivation {
                latest_tree: Arc::clone(&latest_tree),
            },
            SharedActionHandler {
                control_map: Arc::clone(&control_map),
                on_action,
            },
        );
        Self {
            adapter,
            latest_tree,
            control_map,
            control_node_ids: ControlNodeIds::default(),
        }
    }

    pub fn update(&mut self, snapshot: A11yTreeSnapshot) {
        let snapshot = self.control_node_ids.remap(snapshot);
        if let Ok(mut map) = self.control_map.lock() {
            *map = snapshot.control_map;
        }
        if let Ok(mut guard) = self.latest_tree.lock() {
            *guard = snapshot.tree.clone();
        }
        if let Some(events) = self.adapter.update_if_active(|| snapshot.tree) {
            events.raise();
        }
    }
}

pub(crate) struct ControlNodeIds {
    active: HashMap<ControlId, NodeId>,
    next: u64,
}

impl Default for ControlNodeIds {
    fn default() -> Self {
        Self {
            active: HashMap::new(),
            // Reserve a range above the traversal IDs for non-interactive nodes.
            next: 1 << 32,
        }
    }
}

impl ControlNodeIds {
    pub(crate) fn remap(&mut self, mut snapshot: A11yTreeSnapshot) -> A11yTreeSnapshot {
        let previous = std::mem::take(&mut self.active);
        let mut remapped = HashMap::with_capacity(snapshot.control_map.len());
        for (temporary, control) in std::mem::take(&mut snapshot.control_map) {
            // A UIA client can retain old element providers across tree updates.
            // Keep surviving controls stable and never reuse a retired action ID.
            let stable = previous.get(&control).copied().unwrap_or_else(|| {
                let id = NodeId(self.next);
                self.next += 1;
                id
            });
            remapped.insert(temporary, stable);
            self.active.insert(control.clone(), stable);
            snapshot.control_map.insert(stable, control);
        }

        let stable_id = |id| remapped.get(&id).copied().unwrap_or(id);
        for (id, node) in &mut snapshot.tree.nodes {
            *id = stable_id(*id);
            if let Some(active) = node
                .active_descendant()
                .filter(|id| remapped.contains_key(id))
            {
                node.set_active_descendant(stable_id(active));
            }
            if node.children().iter().any(|id| remapped.contains_key(id)) {
                node.set_children(
                    node.children()
                        .iter()
                        .copied()
                        .map(stable_id)
                        .collect::<Vec<_>>(),
                );
            }
        }
        snapshot.tree.focus = stable_id(snapshot.tree.focus);
        snapshot
    }
}

pub fn minimal_tree(title: &str, width_px: f64, height_px: f64) -> TreeUpdate {
    let mut root = Node::new(Role::Window);
    root.set_label(title);
    root.set_bounds(Rect {
        x0: 0.0,
        y0: 0.0,
        x1: width_px,
        y1: height_px,
    });
    TreeUpdate {
        nodes: vec![(ROOT_NODE_ID, root)],
        tree: Some(TreeInfo::new(ROOT_NODE_ID)),
        tree_id: TreeId::ROOT,
        focus: ROOT_NODE_ID,
    }
}

struct TreeBuilder {
    next_id: u64,
    nodes: Vec<(NodeId, Node)>,
    control_map: HashMap<NodeId, ControlId>,
    scale: f64,
    offset_x_px: f64,
    offset_y_px: f64,
    focused_control: Option<ControlId>,
    focus_node: NodeId,
}

impl TreeBuilder {
    fn new(scale: f64, focused_control: Option<&ControlId>) -> Self {
        Self::new_with_offset(scale, focused_control, 0.0, 0.0)
    }

    fn new_with_offset(
        scale: f64,
        focused_control: Option<&ControlId>,
        offset_x_px: f64,
        offset_y_px: f64,
    ) -> Self {
        Self {
            next_id: 2,
            nodes: Vec::new(),
            control_map: HashMap::new(),
            scale,
            offset_x_px,
            offset_y_px,
            focused_control: focused_control.cloned(),
            focus_node: ROOT_NODE_ID,
        }
    }

    fn alloc_id(&mut self) -> NodeId {
        let id = NodeId(self.next_id);
        self.next_id += 1;
        id
    }

    fn phys_rect(&self, r: LogicalRect) -> Rect {
        Rect {
            x0: self.offset_x_px + f64::from(r.x) * self.scale,
            y0: self.offset_y_px + f64::from(r.y) * self.scale,
            x1: self.offset_x_px + f64::from(r.right()) * self.scale,
            y1: self.offset_y_px + f64::from(r.bottom()) * self.scale,
        }
    }

    fn push_node(&mut self, id: NodeId, node: Node) -> NodeId {
        self.nodes.push((id, node));
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn push_control_button(
        &mut self,
        ctrl_id: ControlId,
        label: &str,
        hit_map: &OverlayHitMap,
        fallback_rect: LogicalRect,
        disabled: bool,
        toggled: Option<bool>,
        expanded: Option<bool>,
    ) -> NodeId {
        let id = self.alloc_id();
        let rect = hit_map.control_rect(&ctrl_id).unwrap_or(fallback_rect);
        let mut node = Node::new(Role::Button);
        node.set_label(label);
        node.set_bounds(self.phys_rect(rect));
        if disabled {
            node.set_disabled();
        } else {
            node.add_action(Action::Click);
        }
        node.add_action(Action::Focus);
        if let Some(t) = toggled {
            node.set_toggled(if t { Toggled::True } else { Toggled::False });
        }
        if let Some(exp) = expanded {
            node.set_expanded(exp);
            if !disabled
                && matches!(
                    &ctrl_id,
                    ControlId::PeekToggle(_) | ControlId::PopoverLegend
                )
            {
                node.add_action(if exp {
                    Action::Collapse
                } else {
                    Action::Expand
                });
            }
        }
        if self.focused_control.as_ref() == Some(&ctrl_id) {
            self.focus_node = id;
        }
        self.control_map.insert(id, ctrl_id);
        self.push_node(id, node)
    }

    fn finish(
        mut self,
        root_role: Role,
        root_label: &str,
        lw: f64,
        lh: f64,
        children: Vec<NodeId>,
    ) -> A11yTreeSnapshot {
        let mut root = Node::new(root_role);
        root.set_label(root_label);
        root.set_bounds(Rect {
            x0: self.offset_x_px,
            y0: self.offset_y_px,
            x1: self.offset_x_px + lw * self.scale,
            y1: self.offset_y_px + lh * self.scale,
        });
        root.set_children(children);
        let mut all_nodes = Vec::with_capacity(self.nodes.len() + 1);
        all_nodes.push((ROOT_NODE_ID, root));
        all_nodes.append(&mut self.nodes);
        A11yTreeSnapshot {
            tree: TreeUpdate {
                nodes: all_nodes,
                tree: Some(TreeInfo::new(ROOT_NODE_ID)),
                tree_id: TreeId::ROOT,
                focus: self.focus_node,
            },
            control_map: self.control_map,
        }
    }
}

pub fn build_small_a11y_tree(
    model: &SmallOverlayModel,
    hit_map: &OverlayHitMap,
    focused_control: Option<&ControlId>,
    scale: f64,
) -> A11yTreeSnapshot {
    let mut b = TreeBuilder::new(scale, focused_control);
    let mut root_children = Vec::new();
    let lw = model.width as f32;
    let lh = model.height as f32;

    if let Some(ref guide) = model.empty_guide {
        let gid = b.alloc_id();
        let mut gnode = Node::new(Role::Label);
        gnode.set_value(guide.small_heading.as_str());
        gnode.set_bounds(b.phys_rect(LogicalRect::new(10.0, 6.0, lw - 20.0, 20.0)));
        root_children.push(b.push_node(gid, gnode));

        root_children.push(b.push_control_button(
            ControlId::OpenSettings,
            &guide.small_action,
            hit_map,
            LogicalRect::new(10.0, 26.0, lw - 34.0, 22.0),
            false,
            None,
            None,
        ));
    } else {
        for (idx, cell) in model.cells.iter().enumerate() {
            let cx0 = 6.0 + idx as f32 * 72.0;
            let cell_rect = LogicalRect::new(cx0, 0.0, 72.0, lh);
            let cell_id = b.alloc_id();
            let mut cnode = Node::new(Role::Group);
            cnode.set_label(cell.label.as_str());
            cnode.set_bounds(b.phys_rect(cell_rect));
            if cell.value.is_some() {
                cnode.set_value(crate::overlay_model::percent_text(Some(cell.remaining)));
                cnode.set_numeric_value(cell.remaining);
                cnode.set_min_numeric_value(0.0);
                cnode.set_max_numeric_value(100.0);
            } else if let Some(ref sw) = cell.status_word {
                cnode.set_value(sw.as_str());
                cnode.set_live(Live::Polite);
            }
            if let Some(ref act) = cell.action {
                let ctrl = match act.kind {
                    SmallActionKind::OpenClaudeSettings => {
                        ControlId::OpenClaudeSettings(cell.provider)
                    }
                    SmallActionKind::ChooseCli => ControlId::CliChoose(cell.provider),
                };
                let btn_id = b.push_control_button(
                    ctrl,
                    &act.aria_label,
                    hit_map,
                    LogicalRect::new(cx0 + 18.0, 7.0, 42.0, 42.0),
                    act.pending,
                    None,
                    None,
                );
                cnode.set_children(vec![btn_id]);
            }
            root_children.push(b.push_node(cell_id, cnode));
        }
    }

    root_children.push(b.push_control_button(
        ControlId::MoreMenu,
        "Menu",
        hit_map,
        LogicalRect::new(lw - 14.0, (lh - 30.0) * 0.5, 14.0, 30.0),
        false,
        None,
        None,
    ));

    b.finish(
        Role::Window,
        &model.group_label,
        model.width,
        model.height,
        root_children,
    )
}

// Keep the live text independent of percentage and forecast time updates.
fn weekly_warning(
    b: &mut TreeBuilder,
    row: &mut Node,
    provider: crate::usage::ProviderId,
    chip: Option<&crate::overlay_model::WeeklyChipModel>,
) {
    if let Some(message) = chip.and_then(|c| c.announcement.as_deref()) {
        let mut warning = Node::new(Role::Label);
        warning.set_live(Live::Polite);
        warning.set_value(message);
        let id = NodeId((1 << 31) + provider as u64);
        row.set_children(vec![b.push_node(id, warning)]);
    }
}

pub fn build_middle_a11y_tree(
    model: &MiddleOverlayModel,
    hit_map: &OverlayHitMap,
    focused_control: Option<&ControlId>,
    scale: f64,
) -> A11yTreeSnapshot {
    let mut b = TreeBuilder::new(scale, focused_control);
    let mut root_children = Vec::new();
    let lw = model.width as f32;
    let lh = model.height as f32;

    if let Some(ref guide) = model.empty_guide {
        let gid = b.alloc_id();
        let mut gnode = Node::new(Role::Label);
        gnode.set_value(guide.title.as_str());
        gnode.set_bounds(b.phys_rect(LogicalRect::new(12.0, 12.0, lw - 110.0, 48.0)));
        root_children.push(b.push_node(gid, gnode));

        root_children.push(b.push_control_button(
            ControlId::OpenSettings,
            &guide.action_label,
            hit_map,
            LogicalRect::new(lw - 98.0, 22.0, 84.0, 28.0),
            false,
            None,
            None,
        ));
    } else if let Some(ref single) = model.single {
        let lid = b.alloc_id();
        let mut lnode = Node::new(Role::Group);
        lnode.set_label(single.aria_label.as_str());
        weekly_warning(
            &mut b,
            &mut lnode,
            single.provider,
            single.weekly_chip.as_ref(),
        );
        lnode.set_bounds(b.phys_rect(LogicalRect::new(0.0, 0.0, lw - 32.0, lh)));
        if let Some(ref v) = single.value {
            lnode.set_value(v.as_str());
        }
        if let Some(rem) = single.gauge.as_ref().and_then(|g| g.remaining) {
            lnode.set_numeric_value(rem);
            lnode.set_min_numeric_value(0.0);
            lnode.set_max_numeric_value(100.0);
        }
        if single.is_status {
            lnode.set_live(Live::Polite);
            if let Some(ref act) = single.action {
                let ctrl = if hit_map
                    .control_rect(&ControlId::OpenClaudeSettings(single.provider))
                    .is_some()
                {
                    ControlId::OpenClaudeSettings(single.provider)
                } else {
                    ControlId::CliChoose(single.provider)
                };
                let btn = b.push_control_button(
                    ctrl,
                    &act.label,
                    hit_map,
                    LogicalRect::new(lw - 110.0, 22.0, 74.0, 26.0),
                    act.pending,
                    None,
                    None,
                );
                lnode.set_children(vec![btn]);
            }
        }
        root_children.push(b.push_node(lid, lnode));
    } else {
        for (idx, strip) in model.strips.iter().enumerate() {
            let sy = 6.0 + idx as f32 * 36.0;
            let sid = b.alloc_id();
            let mut snode = Node::new(Role::Group);
            snode.set_label(strip.aria_label.as_str());
            weekly_warning(
                &mut b,
                &mut snode,
                strip.provider,
                strip.weekly_chip.as_ref(),
            );
            snode.set_bounds(b.phys_rect(LogicalRect::new(6.0, sy, lw - 34.0, 36.0)));
            if let Some(ref v) = strip.value {
                snode.set_value(v.as_str());
            }
            if let Some(rem) = strip.gauge.as_ref().and_then(|g| g.remaining) {
                snode.set_numeric_value(rem);
                snode.set_min_numeric_value(0.0);
                snode.set_max_numeric_value(100.0);
            }
            if strip.is_status {
                snode.set_live(Live::Polite);
                if let Some(ref act) = strip.action {
                    let ctrl = if hit_map
                        .control_rect(&ControlId::OpenClaudeSettings(strip.provider))
                        .is_some()
                    {
                        ControlId::OpenClaudeSettings(strip.provider)
                    } else {
                        ControlId::CliChoose(strip.provider)
                    };
                    let btn = b.push_control_button(
                        ctrl,
                        &act.label,
                        hit_map,
                        LogicalRect::new(lw - 108.0, sy + 6.0, 72.0, 24.0),
                        act.pending,
                        None,
                        None,
                    );
                    snode.set_children(vec![btn]);
                }
            }
            root_children.push(b.push_node(sid, snode));
        }
    }

    root_children.push(b.push_control_button(
        ControlId::MoreMenu,
        &model.more_menu_label,
        hit_map,
        LogicalRect::new(lw - 28.0, 6.0, 24.0, 24.0),
        false,
        None,
        None,
    ));

    if let Some(ref risk_label) = model.hidden_risk_label {
        root_children.push(b.push_control_button(
            ControlId::HiddenRisk,
            risk_label,
            hit_map,
            LogicalRect::new(lw - 24.0, 28.0, 20.0, 20.0),
            false,
            None,
            None,
        ));
    }

    b.finish(
        Role::Window,
        "QuotaPacer",
        model.width,
        model.height,
        root_children,
    )
}

pub fn build_large_a11y_tree(
    model: &LargeOverlayModel,
    viewport_height: f64,
    hit_map: &OverlayHitMap,
    focused_control: Option<&ControlId>,
    peek_window_id: Option<&str>,
    scale: f64,
) -> A11yTreeSnapshot {
    let mut b = TreeBuilder::new(scale, focused_control);
    let mut root_children = Vec::new();
    let lw = model.width as f32;
    let lh = viewport_height.max(40.0) as f32;

    // Header chip toolbar (when enabled >= 2)
    if model.show_provider_chips && !model.chips.is_empty() {
        let mut chip_ids = Vec::with_capacity(model.chips.len());
        for (idx, chip) in model.chips.iter().enumerate() {
            let cid = b.push_control_button(
                ControlId::ProviderChip(chip.provider),
                &chip.label,
                hit_map,
                LogicalRect::new(10.0 + idx as f32 * 28.0, 9.0, 26.0, 22.0),
                chip.locked,
                Some(chip.active),
                None,
            );
            chip_ids.push(cid);
        }
        let tb_id = b.alloc_id();
        let mut tb = Node::new(Role::Toolbar);
        tb.set_label(model.chips_group_label.as_str());
        tb.set_bounds(b.phys_rect(LogicalRect::new(
            8.0,
            6.0,
            (model.chips.len() as f32) * 28.0 + 8.0,
            28.0,
        )));
        tb.set_children(chip_ids);
        root_children.push(b.push_node(tb_id, tb));
    }

    root_children.push(b.push_control_button(
        ControlId::MoreMenu,
        &model.more_menu_label,
        hit_map,
        LogicalRect::new(lw - 34.0, 6.0, 28.0, 28.0),
        false,
        None,
        None,
    ));

    if let Some(ref guide) = model.empty_guide {
        let gid = b.alloc_id();
        let mut gnode = Node::new(Role::Label);
        gnode.set_value(format!("{} — {}", guide.title, guide.large_description));
        gnode.set_bounds(b.phys_rect(LogicalRect::new(24.0, 60.0, lw - 48.0, 90.0)));
        root_children.push(b.push_node(gid, gnode));

        root_children.push(b.push_control_button(
            ControlId::OpenSettings,
            &guide.action_label,
            hit_map,
            LogicalRect::new((lw - 120.0) * 0.5, 160.0, 120.0, 30.0),
            false,
            None,
            None,
        ));
    } else {
        for section in &model.sections {
            let mut sec_children = Vec::new();
            for row in &section.rows {
                match row {
                    LargeRowModel::Window(lane) => {
                        let lid = b.alloc_id();
                        let (top, bottom) = hit_map
                            .lane_anchors
                            .get(&lane.window_id)
                            .copied()
                            .unwrap_or((40.0, 84.0));
                        let lane_rect =
                            LogicalRect::new(8.0, top as f32, lw - 16.0, (bottom - top) as f32);
                        let mut lnode = Node::new(Role::Group);
                        lnode.set_label(lane.aria_label.as_str());
                        lnode.set_value(lane.value.as_str());
                        if let Some(rem) = lane.gauge.remaining {
                            lnode.set_numeric_value(rem);
                            lnode.set_min_numeric_value(0.0);
                            lnode.set_max_numeric_value(100.0);
                        }
                        lnode.set_bounds(b.phys_rect(lane_rect));
                        if lane.peekable {
                            let is_open = peek_window_id == Some(lane.window_id.as_str());
                            let peek_label = lane
                                .peek_aria_label
                                .as_deref()
                                .unwrap_or(lane.label.as_str());
                            let pid = b.push_control_button(
                                ControlId::PeekToggle(lane.window_id.clone()),
                                peek_label,
                                hit_map,
                                LogicalRect::new(lane_rect.x + 4.0, lane_rect.y + 4.0, 22.0, 22.0),
                                false,
                                None,
                                Some(is_open),
                            );
                            lnode.set_children(vec![pid]);
                        }
                        sec_children.push(b.push_node(lid, lnode));
                    }
                    LargeRowModel::Status(status) => {
                        let sid = b.alloc_id();
                        let mut snode = Node::new(Role::Group);
                        snode.set_label(status.aria_label.as_str());
                        snode.set_live(Live::Polite);
                        snode.set_bounds(b.phys_rect(LogicalRect::new(8.0, 44.0, lw - 16.0, 44.0)));
                        let mut btns = Vec::new();
                        if let Some(ref consent) = status.consent_button {
                            btns.push(b.push_control_button(
                                ControlId::OpenClaudeSettings(status.provider),
                                &consent.label,
                                hit_map,
                                LogicalRect::new(lw - 96.0, 50.0, 82.0, 26.0),
                                consent.pending,
                                None,
                                None,
                            ));
                        }
                        if let Some(ref choose) = status.cli_choose_button {
                            btns.push(b.push_control_button(
                                ControlId::CliChoose(status.provider),
                                &choose.label,
                                hit_map,
                                LogicalRect::new(lw - 160.0, 50.0, 76.0, 26.0),
                                choose.pending,
                                None,
                                None,
                            ));
                        }
                        if let Some(ref auto_lbl) = status.cli_auto_button {
                            let disabled =
                                status.cli_choose_button.as_ref().is_some_and(|c| c.pending);
                            btns.push(b.push_control_button(
                                ControlId::CliAuto(status.provider),
                                auto_lbl,
                                hit_map,
                                LogicalRect::new(lw - 78.0, 50.0, 64.0, 26.0),
                                disabled,
                                None,
                                None,
                            ));
                        }
                        if !btns.is_empty() {
                            snode.set_children(btns);
                        }
                        sec_children.push(b.push_node(sid, snode));
                    }
                    LargeRowModel::Footnote(foot) => {
                        let fid = b.alloc_id();
                        let mut fnode = Node::new(Role::Label);
                        fnode.set_value(foot.text.as_str());
                        fnode.set_bounds(b.phys_rect(LogicalRect::new(
                            12.0,
                            lh - 22.0,
                            lw - 24.0,
                            20.0,
                        )));
                        sec_children.push(b.push_node(fid, fnode));
                    }
                }
            }
            let sec_id = b.alloc_id();
            let mut sec_node = Node::new(Role::Group);
            sec_node.set_label(section.provider_name.as_str());
            sec_node.set_bounds(b.phys_rect(LogicalRect::new(
                8.0,
                40.0,
                lw - 16.0,
                section.height as f32,
            )));
            sec_node.set_children(sec_children);
            root_children.push(b.push_node(sec_id, sec_node));
        }
    }

    b.finish(
        Role::Window,
        &model.aria_label,
        model.width,
        viewport_height.max(40.0),
        root_children,
    )
}

pub fn build_popover_a11y_tree(
    model: &LaneDrawerModel,
    hit_map: &OverlayHitMap,
    legend_open: bool,
    focused_control: Option<&ControlId>,
    scale: f64,
) -> A11yTreeSnapshot {
    let (pad_l, pad_t, _, _) = popover_shadow_insets_px(scale);
    let mut b =
        TreeBuilder::new_with_offset(scale, focused_control, f64::from(pad_l), f64::from(pad_t));
    let mut root_children = Vec::new();
    let lw = 344.0f32;
    let lh = model.height as f32;

    // Stats group (3 tiles)
    let mut stat_ids = Vec::with_capacity(3);
    for (i, stat) in model.stats.iter().enumerate() {
        let id = b.alloc_id();
        let mut node = Node::new(Role::Label);
        let full = match stat.detail.as_deref() {
            Some(d) if !d.is_empty() => format!("{}: {} ({})", stat.label, stat.value, d),
            _ => format!("{}: {}", stat.label, stat.value),
        };
        node.set_value(full);
        node.set_bounds(b.phys_rect(LogicalRect::new(12.0 + i as f32 * 106.0, 10.0, 106.0, 66.0)));
        stat_ids.push(b.push_node(id, node));
    }
    let stats_gid = b.alloc_id();
    let mut stats_g = Node::new(Role::Group);
    stats_g.set_bounds(b.phys_rect(LogicalRect::new(11.0, 10.0, 322.0, 66.0)));
    stats_g.set_children(stat_ids);
    root_children.push(b.push_node(stats_gid, stats_g));

    // Weekly allocation (if present)
    if let Some(ref alloc) = model.allocation {
        let aid = b.alloc_id();
        let mut anode = Node::new(Role::Group);
        anode.set_label(alloc.aria_label.as_str());
        anode.set_bounds(b.phys_rect(LogicalRect::new(11.0, 84.0, 322.0, 66.0)));
        root_children.push(b.push_node(aid, anode));
    } else if let Some(ref pend) = model.allocation_pending {
        let aid = b.alloc_id();
        let mut anode = Node::new(Role::Label);
        anode.set_value(format!("{}: {}", pend.heading, pend.message));
        anode.set_bounds(b.phys_rect(LogicalRect::new(11.0, 84.0, 322.0, 66.0)));
        root_children.push(b.push_node(aid, anode));
    }

    // Basis & rates line
    let bid = b.alloc_id();
    let mut bnode = Node::new(Role::Label);
    let rates_summary = format!(
        "{} {} · {} {}",
        model.basis.forecast_key,
        model.basis.forecast_rate,
        model.basis.average_key,
        model.basis.average_rate
    );
    let basis_label = match (&model.basis.basis_key, &model.basis.basis_value) {
        (Some(k), Some(v)) => format!("{k} {v} — {rates_summary}"),
        _ => rates_summary,
    };
    bnode.set_value(basis_label);
    bnode.set_bounds(b.phys_rect(LogicalRect::new(11.0, lh - 96.0, 322.0, 36.0)));
    root_children.push(b.push_node(bid, bnode));

    // Timeline or Risk block
    if let Some(ref tl) = model.timeline {
        let tid = b.alloc_id();
        let mut tnode = Node::new(Role::Group);
        tnode.set_label(tl.aria_label.as_str());
        tnode.set_bounds(b.phys_rect(LogicalRect::new(11.0, lh - 64.0, 322.0, 28.0)));
        root_children.push(b.push_node(tid, tnode));
    } else if let Some(ref rk) = model.risk_block {
        let rid = b.alloc_id();
        let mut rnode = Node::new(Role::Group);
        rnode.set_label(format!(
            "{} — {} {}, {} {}, {} {} ({})",
            rk.milestones_aria_label,
            rk.now_key,
            rk.now_clock,
            rk.exhaustion_key,
            rk.exhaustion_clock,
            rk.reset_key,
            rk.reset_clock,
            rk.lead_text
        ));
        rnode.set_bounds(b.phys_rect(LogicalRect::new(11.0, lh - 116.0, 322.0, 80.0)));
        root_children.push(b.push_node(rid, rnode));
    }

    // Footer legend button & optional weekly plan link
    root_children.push(b.push_control_button(
        ControlId::PopoverLegend,
        &model.footer.legend_aria_label,
        hit_map,
        LogicalRect::new(120.0, lh - 28.0, 18.0, 18.0),
        false,
        None,
        Some(legend_open),
    ));

    if legend_open && !model.footer.legend_lines.is_empty() {
        let lid = b.alloc_id();
        let mut lnode = Node::new(Role::Tooltip);
        lnode.set_label(model.footer.legend_lines.join(" / "));
        lnode.set_bounds(b.phys_rect(LogicalRect::new(10.0, lh - 110.0, lw - 20.0, 76.0)));
        root_children.push(b.push_node(lid, lnode));
    }

    if let Some(ref link_label) = model.footer.weekly_plan_link {
        root_children.push(b.push_control_button(
            ControlId::PopoverWeeklyPlan,
            link_label,
            hit_map,
            LogicalRect::new(lw - 130.0, lh - 28.0, 118.0, 18.0),
            false,
            None,
            None,
        ));
    }

    b.finish(
        Role::Dialog,
        &model.aria_label,
        344.0,
        model.height,
        root_children,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uia_control_ids_survive_reordering_and_retire_on_removal() {
        fn snapshot(controls: &[ControlId]) -> A11yTreeSnapshot {
            let mut builder = TreeBuilder::new(1.0, controls.last());
            let hit_map = OverlayHitMap::default();
            let children = controls
                .iter()
                .map(|control| {
                    builder.push_control_button(
                        control.clone(),
                        "Button",
                        &hit_map,
                        LogicalRect::new(0.0, 0.0, 10.0, 10.0),
                        false,
                        None,
                        None,
                    )
                })
                .collect();
            builder.finish(Role::Window, "QuotaPacer", 100.0, 100.0, children)
        }

        let menu = ControlId::MoreMenu;
        let settings = ControlId::OpenSettings;
        let mut ids = ControlNodeIds::default();
        let first = ids.remap(snapshot(&[menu.clone(), settings.clone()]));
        let settings_id = first.tree.focus;
        let menu_id = ids.active[&menu];

        let reordered = ids.remap(snapshot(&[settings.clone(), menu.clone()]));
        assert_eq!(
            reordered.tree.nodes[0].1.children(),
            &[settings_id, menu_id]
        );
        assert_eq!(reordered.tree.focus, menu_id);
        assert_eq!(reordered.control_map[&settings_id], settings);

        let hidden = ids.remap(snapshot(std::slice::from_ref(&menu)));
        assert!(!hidden.control_map.contains_key(&settings_id));
        let restored = ids.remap(snapshot(&[menu, settings]));
        assert_ne!(restored.tree.focus, settings_id);
    }

    #[test]
    fn uia_peek_control_exposes_the_appropriate_expand_collapse_action() {
        for ctrl in [
            ControlId::PeekToggle("lane".into()),
            ControlId::PopoverLegend,
        ] {
            for (expanded, action) in [(false, Action::Expand), (true, Action::Collapse)] {
                let mut builder = TreeBuilder::new(1.0, None);
                let id = builder.push_control_button(
                    ctrl.clone(),
                    "Details",
                    &OverlayHitMap::default(),
                    LogicalRect::new(0.0, 0.0, 20.0, 20.0),
                    false,
                    None,
                    Some(expanded),
                );
                let node = &builder
                    .nodes
                    .iter()
                    .find(|(node_id, _)| *node_id == id)
                    .unwrap()
                    .1;
                assert_eq!(node.is_expanded(), Some(expanded));
                assert!(node.supports_action(action));
            }
        }
    }
    use crate::native_overlay::painter::{OverlayPainter, PaintInteraction, PopoverInteraction};
    use crate::overlay_model::{
        build_lane_drawer, build_large_overlay, build_middle_overlay, build_small_overlay,
        ClockContext, ProviderUiContext,
    };
    use crate::pace::PaceViewState;
    use crate::settings::Language;
    use crate::usage::{project_overlay_layout, ProviderId, ProviderUsageState, UsageViewState};
    use serde::Deserialize;
    use std::path::PathBuf;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FixtureFile {
        now_ms: i64,
        scenarios: Vec<FixtureScenario>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FixtureScenario {
        providers: Vec<ProviderUsageState>,
        pace: PaceViewState,
        saved_display_providers: Vec<ProviderId>,
        #[serde(default)]
        drawer_window_ids: Vec<String>,
    }

    #[test]
    fn builds_complete_uia_trees_for_small_middle_large_and_popover() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("test-fixtures");
        let fixture_str = std::fs::read_to_string(dir.join("overlay-contract-fixture.json"))
            .expect("read fixture");
        let fixture: FixtureFile = serde_json::from_str(&fixture_str).expect("parse fixture");
        let clock = ClockContext::fixed(fixture.now_ms, 9 * 3600);
        let ui_ctx: HashMap<ProviderId, ProviderUiContext> = HashMap::new();
        let mut painter = OverlayPainter::new(None);

        let mut saw_weekly_warning = false;
        let mut saw_chips = false;
        let mut saw_numeric_lane = false;
        let mut saw_popover_dialog = false;

        for scenario in &fixture.scenarios {
            let layout =
                project_overlay_layout(&scenario.providers, &scenario.saved_display_providers);
            let usage = UsageViewState {
                revision: 1,
                providers: scenario.providers.clone(),
                layout,
            };

            let mut hm = OverlayHitMap::default();
            let small = build_small_overlay(&usage, &scenario.pace, &ui_ctx, clock, Language::Ko);
            painter.render_small(&small, &PaintInteraction::default(), 1.0, &mut hm);
            let snap = build_small_a11y_tree(&small, &hm, Some(&ControlId::MoreMenu), 1.0);
            assert!(snap.control_map.values().any(|c| c == &ControlId::MoreMenu));
            assert_ne!(snap.tree.focus, ROOT_NODE_ID);

            let middle = build_middle_overlay(&usage, &scenario.pace, &ui_ctx, clock, Language::En);
            painter.render_middle(&middle, &PaintInteraction::default(), 1.0, &mut hm);
            let snap = build_middle_a11y_tree(&middle, &hm, None, 1.0);
            assert!(snap.control_map.values().any(|c| c == &ControlId::MoreMenu));

            for chip in middle
                .strips
                .iter()
                .filter_map(|s| s.weekly_chip.as_ref())
                .chain(middle.single.iter().filter_map(|s| s.weekly_chip.as_ref()))
            {
                assert!(snap
                    .tree
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label().is_some_and(|label| label.contains(&chip.label))));
                if let Some(message) = &chip.announcement {
                    saw_weekly_warning = true;
                    assert_eq!(
                        snap.tree
                            .nodes
                            .iter()
                            .filter(|(_, n)| n.live() == Some(Live::Polite)
                                && n.value() == Some(message.as_str()))
                            .count(),
                        1
                    );
                }
            }
            let large = build_large_overlay(
                &usage,
                &scenario.pace,
                &scenario.saved_display_providers,
                &ui_ctx,
                clock,
                Language::Ko,
            );
            painter.render_large(
                &large,
                large.height,
                &PaintInteraction::default(),
                1.0,
                &mut hm,
            );
            let snap = build_large_a11y_tree(
                &large,
                large.height,
                &hm,
                Some(&ControlId::MoreMenu),
                None,
                1.0,
            );
            if snap
                .control_map
                .values()
                .any(|c| matches!(c, ControlId::ProviderChip(_)))
            {
                saw_chips = true;
            }
            if snap
                .tree
                .nodes
                .iter()
                .any(|(_, n)| n.numeric_value().is_some())
            {
                saw_numeric_lane = true;
            }

            for wid in &scenario.drawer_window_ids {
                if let Some(drawer) =
                    build_lane_drawer(&usage, &scenario.pace, wid, clock, Language::Ko)
                {
                    let mut phm = OverlayHitMap::default();
                    let _ = painter.render_lane_drawer(
                        &drawer,
                        &PopoverInteraction {
                            legend_open: true,
                            ..Default::default()
                        },
                        1.0,
                        &mut phm,
                    );
                    let psnap = build_popover_a11y_tree(
                        &drawer,
                        &phm,
                        true,
                        Some(&ControlId::PopoverLegend),
                        1.0,
                    );
                    assert_eq!(psnap.tree.nodes[0].1.role(), Role::Dialog);
                    let root_bounds = psnap.tree.nodes[0].1.bounds().expect("dialog bounds");
                    let (pad_l, pad_t, _, _) = popover_shadow_insets_px(1.0);
                    assert_eq!(root_bounds.x0, f64::from(pad_l));
                    assert_eq!(root_bounds.y0, f64::from(pad_t));
                    assert_eq!(root_bounds.x1, f64::from(pad_l) + 344.0);
                    assert_eq!(root_bounds.y1, f64::from(pad_t) + drawer.height);
                    assert!(psnap
                        .control_map
                        .values()
                        .any(|c| c == &ControlId::PopoverLegend));
                    assert_ne!(psnap.tree.focus, ROOT_NODE_ID);
                    saw_popover_dialog = true;
                }
            }
        }

        assert!(saw_weekly_warning);
        assert!(saw_chips);
        assert!(saw_numeric_lane);
        assert!(saw_popover_dialog);
    }
}
