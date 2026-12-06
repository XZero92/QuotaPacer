//! Windows UI Automation (UIA) bridge powered by `accesskit_windows::SubclassingAdapter`.
//!
//! IMPORTANT: `accesskit_windows::SubclassingAdapter::new` MUST be called BEFORE the HWND is
//! shown (`visible(false)`), otherwise AccessKit panics. We attach the adapter at window creation
//! time and push live `TreeUpdate` snapshots whenever the overlay model or focus changes.

#![cfg(windows)]
#![allow(dead_code)]

use accesskit::{
    ActionHandler, ActionRequest, ActivationHandler, Node, NodeId, Rect, Role, TreeId, TreeInfo,
    TreeUpdate,
};
use accesskit_windows::{SubclassingAdapter, HWND};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

pub const ROOT_NODE_ID: NodeId = NodeId(1);

struct SharedActivation {
    latest_tree: Arc<Mutex<TreeUpdate>>,
}

impl ActivationHandler for SharedActivation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.latest_tree.lock().ok().map(|guard| guard.clone())
    }
}

struct SharedActionHandler {
    on_action: Arc<dyn Fn(ActionRequest) + Send + Sync>,
}

impl ActionHandler for SharedActionHandler {
    fn do_action(&mut self, request: ActionRequest) {
        (self.on_action)(request);
    }
}

pub struct WindowA11y {
    adapter: SubclassingAdapter,
    latest_tree: Arc<Mutex<TreeUpdate>>,
}

// SAFETY: All AccessKit updates are dispatched exclusively on the main UI thread.
unsafe impl Send for WindowA11y {}

impl WindowA11y {
    pub fn attach(
        hwnd: isize,
        initial_title: &str,
        width_px: f64,
        height_px: f64,
        on_action: Arc<dyn Fn(ActionRequest) + Send + Sync>,
    ) -> Self {
        let initial = minimal_tree(initial_title, width_px, height_px);
        let latest_tree = Arc::new(Mutex::new(initial));
        let adapter = SubclassingAdapter::new(
            HWND(hwnd as *mut c_void),
            SharedActivation {
                latest_tree: Arc::clone(&latest_tree),
            },
            SharedActionHandler { on_action },
        );
        Self {
            adapter,
            latest_tree,
        }
    }

    pub fn update(&mut self, tree: TreeUpdate) {
        if let Ok(mut guard) = self.latest_tree.lock() {
            *guard = tree.clone();
        }
        if let Some(events) = self.adapter.update_if_active(|| tree) {
            events.raise();
        }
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
