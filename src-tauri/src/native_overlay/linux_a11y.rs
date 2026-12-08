//! Linux GTK3 ATK / AT-SPI2 accessibility bridge.
//!
//! Projects our shared `A11yTreeSnapshot` (`accesskit::TreeUpdate` + `ControlNodeIds`)
//! directly into GTK3's built-in `libatk-bridge-2.0` via a custom `GtkDrawingArea`
//! subclass (`QpDrawingArea`) whose accessible (`QpCanvasAccessible`) subclasses
//! `GtkWidgetAccessible` and exposes `QpAtkNode` children implementing `AtkObject`,
//! `AtkAction`, `AtkValue`, and `AtkComponent`.
//!
//! This keeps the entire QuotaPacer process (overlay, lane popover, GTK context menus,
//! and on-demand WebKitGTK Settings window) inside ONE single AT-SPI2 application root
//! with zero duplicate application nodes, zero extra crates, and zero extra D-Bus threads.

#![cfg(target_os = "linux")]

use crate::native_overlay::a11y::{
    A11yActionWithData, A11yControlActionCallback, A11yTreeSnapshot, ControlNodeIds, ROOT_NODE_ID,
};
use crate::native_overlay::layout::ControlId;
use accesskit::{Action, ActionData, Live, Node, NodeId, Rect, Role, Toggled};
use glib::subclass::prelude::*;
use glib::translate::{from_glib_none, ToGlibPtr};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_double, c_int, c_uint, c_void, CStr, CString};
use std::ptr;
use std::rc::Rc;
use std::sync::OnceLock;

// ============================================================================
// 1. Custom GtkDrawingArea subclass (`QpDrawingArea`) using `QpCanvasAccessible`
// ============================================================================

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct QpDrawingArea {}

    #[glib::object_subclass]
    impl ObjectSubclass for QpDrawingArea {
        const NAME: &'static str = "QuotaPacerDrawingArea";
        type Type = super::QpDrawingArea;
        type ParentType = gtk::DrawingArea;

        fn class_init(klass: &mut Self::Class) {
            unsafe {
                gtk::ffi::gtk_widget_class_set_accessible_type(
                    klass as *mut Self::Class as *mut gtk::ffi::GtkWidgetClass,
                    super::qp_canvas_accessible_type(),
                );
            }
        }
    }

    impl ObjectImpl for QpDrawingArea {}
    impl WidgetImpl for QpDrawingArea {}
    impl DrawingAreaImpl for QpDrawingArea {}
}

glib::wrapper! {
    pub struct QpDrawingArea(ObjectSubclass<imp::QpDrawingArea>)
        @extends gtk::DrawingArea, gtk::Widget,
        @implements gtk::Buildable;
}

impl QpDrawingArea {
    pub fn new() -> Self {
        glib::Object::builder().build()
    }
}

impl Default for QpDrawingArea {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// 2. Shared ATK tree data stored on `QpCanvasAccessible` & `QpAtkNode`
// ============================================================================

struct AtkNodeHandle {
    ptr: *mut atk::ffi::AtkObject,
    has_value: bool,
}

impl AtkNodeHandle {
    fn new(ptr: *mut atk::ffi::AtkObject, has_value: bool) -> Self {
        Self { ptr, has_value }
    }

    fn as_ptr(&self) -> *mut atk::ffi::AtkObject {
        self.ptr
    }
}

impl Drop for AtkNodeHandle {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                glib::gobject_ffi::g_object_unref(self.ptr as *mut glib::gobject_ffi::GObject);
            }
            self.ptr = ptr::null_mut();
        }
    }
}

#[derive(Clone)]
struct ActionEntry {
    action: Action,
    name: &'static CStr,
}

struct AtkNodeRecord {
    name: CString,
    description: CString,
    role: atk::ffi::AtkRole,
    children: Vec<NodeId>,
    parent_id: NodeId,
    index_in_parent: c_int,
    bounds_px: Rect,
    disabled: bool,
    focusable: bool,
    focused: bool,
    toggled: Option<bool>,
    expanded: Option<bool>,
    selected: Option<bool>,
    modal: bool,
    value_step: f64,
    can_set_value: bool,
    live: bool,
    numeric_value: Option<(f64, f64, f64, CString)>,
    actions: Vec<ActionEntry>,
    control_id: Option<ControlId>,
}

struct AtkTreeStore {
    canvas_ptr: *mut atk::ffi::AtkObject,
    widget: glib::WeakRef<gtk::Widget>,
    scale: f64,
    root_name: CString,
    root_role: atk::ffi::AtkRole,
    root_children: Vec<NodeId>,
    records: HashMap<NodeId, AtkNodeRecord>,
    handles: HashMap<NodeId, AtkNodeHandle>,
    on_action: A11yActionWithData,
    control_node_ids: ControlNodeIds,
}

type SharedTreeStore = Rc<RefCell<AtkTreeStore>>;

struct CanvasQData {
    store: SharedTreeStore,
}

struct NodeQData {
    store: SharedTreeStore,
    node_id: NodeId,
}

unsafe extern "C" fn drop_box<T>(ptr: *mut c_void) {
    if !ptr.is_null() {
        drop(Box::from_raw(ptr as *mut T));
    }
}

fn canvas_quark() -> glib::ffi::GQuark {
    static QUARK: OnceLock<glib::ffi::GQuark> = OnceLock::new();
    *QUARK.get_or_init(|| unsafe {
        glib::ffi::g_quark_from_static_string(c"qp-canvas-atk-store".as_ptr())
    })
}

fn node_quark() -> glib::ffi::GQuark {
    static QUARK: OnceLock<glib::ffi::GQuark> = OnceLock::new();
    *QUARK.get_or_init(|| unsafe {
        glib::ffi::g_quark_from_static_string(c"qp-node-atk-data".as_ptr())
    })
}

unsafe fn get_canvas_store(obj: *mut atk::ffi::AtkObject) -> Option<SharedTreeStore> {
    let raw = glib::gobject_ffi::g_object_get_qdata(
        obj as *mut glib::gobject_ffi::GObject,
        canvas_quark(),
    ) as *const CanvasQData;
    if raw.is_null() {
        None
    } else {
        Some(Rc::clone(&(*raw).store))
    }
}

unsafe fn get_node_data(obj: *mut atk::ffi::AtkObject) -> Option<(SharedTreeStore, NodeId)> {
    let raw =
        glib::gobject_ffi::g_object_get_qdata(obj as *mut glib::gobject_ffi::GObject, node_quark())
            as *const NodeQData;
    if raw.is_null() {
        None
    } else {
        Some((Rc::clone(&(*raw).store), (*raw).node_id))
    }
}

// ============================================================================
// 3. GType registration for `QpCanvasAccessible` (subclasses `GtkWidgetAccessible`)
// ============================================================================

unsafe extern "C" fn canvas_get_name(obj: *mut atk::ffi::AtkObject) -> *const c_char {
    if let Some(store) = get_canvas_store(obj) {
        let borrow = store.borrow();
        return borrow.root_name.as_ptr();
    }
    ptr::null()
}

unsafe extern "C" fn canvas_get_role(obj: *mut atk::ffi::AtkObject) -> atk::ffi::AtkRole {
    if let Some(store) = get_canvas_store(obj) {
        return store.borrow().root_role;
    }
    atk::ffi::ATK_ROLE_PANEL
}

unsafe extern "C" fn canvas_get_n_children(obj: *mut atk::ffi::AtkObject) -> c_int {
    if let Some(store) = get_canvas_store(obj) {
        return store.borrow().root_children.len() as c_int;
    }
    0
}

unsafe extern "C" fn canvas_ref_child(
    obj: *mut atk::ffi::AtkObject,
    index: c_int,
) -> *mut atk::ffi::AtkObject {
    if index < 0 {
        return ptr::null_mut();
    }
    if let Some(store) = get_canvas_store(obj) {
        let borrow = store.borrow();
        if let Some(&child_id) = borrow.root_children.get(index as usize) {
            if let Some(handle) = borrow.handles.get(&child_id) {
                return glib::gobject_ffi::g_object_ref(
                    handle.as_ptr() as *mut glib::gobject_ffi::GObject
                ) as *mut atk::ffi::AtkObject;
            }
        }
    }
    ptr::null_mut()
}

unsafe extern "C" fn canvas_class_init(klass: *mut c_void, _class_data: *mut c_void) {
    let atk_class = klass as *mut atk::ffi::AtkObjectClass;
    (*atk_class).get_name = Some(canvas_get_name);
    (*atk_class).get_role = Some(canvas_get_role);
    (*atk_class).get_n_children = Some(canvas_get_n_children);
    (*atk_class).ref_child = Some(canvas_ref_child);
}

pub(crate) fn qp_canvas_accessible_type() -> glib::ffi::GType {
    static TYPE: OnceLock<glib::ffi::GType> = OnceLock::new();
    *TYPE.get_or_init(|| unsafe {
        glib::gobject_ffi::g_type_register_static_simple(
            gtk::ffi::gtk_widget_accessible_get_type(),
            c"QuotaPacerCanvasAccessible".as_ptr(),
            std::mem::size_of::<gtk::ffi::GtkWidgetAccessibleClass>() as c_uint,
            Some(canvas_class_init),
            std::mem::size_of::<gtk::ffi::GtkWidgetAccessible>() as c_uint,
            None,
            0,
        )
    })
}

// ============================================================================
// 4. GType registration for `QpAtkNode` (`AtkObject` + Action + Value + Component)
// ============================================================================

unsafe extern "C" fn node_get_name(obj: *mut atk::ffi::AtkObject) -> *const c_char {
    if let Some((store, id)) = get_node_data(obj) {
        let borrow = store.borrow();
        if let Some(rec) = borrow.records.get(&id) {
            return rec.name.as_ptr();
        }
    }
    ptr::null()
}

unsafe extern "C" fn node_get_description(obj: *mut atk::ffi::AtkObject) -> *const c_char {
    if let Some((store, id)) = get_node_data(obj) {
        let borrow = store.borrow();
        if let Some(rec) = borrow.records.get(&id) {
            if !rec.description.as_bytes().is_empty() {
                return rec.description.as_ptr();
            }
        }
    }
    ptr::null()
}

unsafe extern "C" fn node_get_role(obj: *mut atk::ffi::AtkObject) -> atk::ffi::AtkRole {
    if let Some((store, id)) = get_node_data(obj) {
        if let Some(rec) = store.borrow().records.get(&id) {
            return rec.role;
        }
    }
    atk::ffi::ATK_ROLE_PANEL
}

unsafe extern "C" fn node_get_parent(obj: *mut atk::ffi::AtkObject) -> *mut atk::ffi::AtkObject {
    if let Some((store, id)) = get_node_data(obj) {
        let borrow = store.borrow();
        if let Some(rec) = borrow.records.get(&id) {
            if rec.parent_id == ROOT_NODE_ID {
                return borrow.canvas_ptr;
            }
            if let Some(parent_handle) = borrow.handles.get(&rec.parent_id) {
                return parent_handle.as_ptr();
            }
        }
    }
    ptr::null_mut()
}

unsafe extern "C" fn node_get_index_in_parent(obj: *mut atk::ffi::AtkObject) -> c_int {
    if let Some((store, id)) = get_node_data(obj) {
        if let Some(rec) = store.borrow().records.get(&id) {
            return rec.index_in_parent;
        }
    }
    -1
}

unsafe extern "C" fn node_get_n_children(obj: *mut atk::ffi::AtkObject) -> c_int {
    if let Some((store, id)) = get_node_data(obj) {
        if let Some(rec) = store.borrow().records.get(&id) {
            return rec.children.len() as c_int;
        }
    }
    0
}

unsafe extern "C" fn node_ref_child(
    obj: *mut atk::ffi::AtkObject,
    index: c_int,
) -> *mut atk::ffi::AtkObject {
    if index < 0 {
        return ptr::null_mut();
    }
    if let Some((store, id)) = get_node_data(obj) {
        let borrow = store.borrow();
        if let Some(rec) = borrow.records.get(&id) {
            if let Some(&child_id) = rec.children.get(index as usize) {
                if let Some(handle) = borrow.handles.get(&child_id) {
                    return glib::gobject_ffi::g_object_ref(
                        handle.as_ptr() as *mut glib::gobject_ffi::GObject
                    ) as *mut atk::ffi::AtkObject;
                }
            }
        }
    }
    ptr::null_mut()
}

unsafe extern "C" fn node_ref_state_set(
    obj: *mut atk::ffi::AtkObject,
) -> *mut atk::ffi::AtkStateSet {
    let set = atk::ffi::atk_state_set_new();
    if let Some((store, id)) = get_node_data(obj) {
        let borrow = store.borrow();
        if let Some(rec) = borrow.records.get(&id) {
            atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_VISIBLE);
            if rec.bounds_px.width() > 0.0 && rec.bounds_px.height() > 0.0 {
                atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_SHOWING);
            }
            if rec.modal {
                atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_MODAL);
            }
            if let Some(selected) = rec.selected {
                atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_SELECTABLE);
                if selected {
                    atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_SELECTED);
                }
            }
            if !rec.disabled {
                atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_ENABLED);
                atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_SENSITIVE);
            }
            if rec.focusable {
                atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_FOCUSABLE);
            }
            if rec.focused {
                atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_FOCUSED);
            }
            if let Some(checked) = rec.toggled {
                atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_CHECKABLE);
                if checked {
                    atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_CHECKED);
                }
            }
            if let Some(expanded) = rec.expanded {
                atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_EXPANDABLE);
                if expanded {
                    atk::ffi::atk_state_set_add_state(set, atk::ffi::ATK_STATE_EXPANDED);
                }
            }
        }
    }
    set
}

unsafe extern "C" fn node_get_attributes(
    obj: *mut atk::ffi::AtkObject,
) -> *mut atk::ffi::AtkAttributeSet {
    let live = get_node_data(obj).is_some_and(|(store, id)| {
        store
            .borrow()
            .records
            .get(&id)
            .is_some_and(|record| record.live)
    });
    if !live {
        return ptr::null_mut();
    }
    let attr = glib::ffi::g_malloc(std::mem::size_of::<atk::ffi::AtkAttribute>())
        .cast::<atk::ffi::AtkAttribute>();
    attr.write(atk::ffi::AtkAttribute {
        name: glib::ffi::g_strdup(c"container-live".as_ptr()),
        value: glib::ffi::g_strdup(c"polite".as_ptr()),
    });
    glib::ffi::g_slist_prepend(ptr::null_mut(), attr.cast())
}

unsafe extern "C" fn node_class_init(klass: *mut c_void, _class_data: *mut c_void) {
    let atk_class = klass as *mut atk::ffi::AtkObjectClass;
    (*atk_class).get_name = Some(node_get_name);
    (*atk_class).get_description = Some(node_get_description);
    (*atk_class).get_role = Some(node_get_role);
    (*atk_class).get_parent = Some(node_get_parent);
    (*atk_class).get_index_in_parent = Some(node_get_index_in_parent);
    (*atk_class).get_n_children = Some(node_get_n_children);
    (*atk_class).ref_child = Some(node_ref_child);
    (*atk_class).ref_state_set = Some(node_ref_state_set);
    (*atk_class).get_attributes = Some(node_get_attributes);
}

// ---- AtkAction implementation ----

unsafe extern "C" fn action_get_n_actions(action: *mut atk::ffi::AtkAction) -> c_int {
    if let Some((store, id)) = get_node_data(action as *mut atk::ffi::AtkObject) {
        if let Some(rec) = store.borrow().records.get(&id) {
            return rec.actions.len() as c_int;
        }
    }
    0
}

unsafe extern "C" fn action_get_name(
    action: *mut atk::ffi::AtkAction,
    index: c_int,
) -> *const c_char {
    if index < 0 {
        return ptr::null();
    }
    if let Some((store, id)) = get_node_data(action as *mut atk::ffi::AtkObject) {
        if let Some(rec) = store.borrow().records.get(&id) {
            if let Some(entry) = rec.actions.get(index as usize) {
                return entry.name.as_ptr();
            }
        }
    }
    ptr::null()
}

unsafe extern "C" fn action_do_action(
    action: *mut atk::ffi::AtkAction,
    index: c_int,
) -> glib::ffi::gboolean {
    if index < 0 {
        return 0;
    }
    if let Some((store, id)) = get_node_data(action as *mut atk::ffi::AtkObject) {
        let dispatch = {
            let borrow = store.borrow();
            borrow.records.get(&id).and_then(|rec| {
                let entry = rec.actions.get(index as usize)?;
                let ctrl = rec.control_id.clone()?;
                Some((borrow.on_action.clone(), entry.action, ctrl))
            })
        };
        if let Some((cb, act, ctrl)) = dispatch {
            cb(act, ctrl, None);
            return 1;
        }
    }
    0
}

unsafe extern "C" fn action_iface_init(iface: *mut c_void, _iface_data: *mut c_void) {
    let iface = iface as *mut atk::ffi::AtkActionIface;
    (*iface).get_n_actions = Some(action_get_n_actions);
    (*iface).get_name = Some(action_get_name);
    (*iface).do_action = Some(action_do_action);
}

// ---- AtkValue implementation ----

unsafe extern "C" fn value_get_value_and_text(
    val_obj: *mut atk::ffi::AtkValue,
    value: *mut c_double,
    text: *mut *mut c_char,
) {
    if let Some((store, id)) = get_node_data(val_obj as *mut atk::ffi::AtkObject) {
        if let Some(rec) = store.borrow().records.get(&id) {
            if let Some((cur, _, _, ref txt)) = rec.numeric_value {
                if !value.is_null() {
                    *value = cur;
                }
                if !text.is_null() {
                    *text = glib::ffi::g_strdup(txt.as_ptr());
                }
                return;
            }
        }
    }
    if !value.is_null() {
        *value = 0.0;
    }
    if !text.is_null() {
        *text = ptr::null_mut();
    }
}

unsafe fn set_gvalue_double(gval: *mut glib::gobject_ffi::GValue, v: f64) {
    if gval.is_null() {
        return;
    }
    glib::gobject_ffi::g_value_init(gval, glib::gobject_ffi::G_TYPE_DOUBLE);
    glib::gobject_ffi::g_value_set_double(gval, v);
}

unsafe extern "C" fn value_get_current(
    val_obj: *mut atk::ffi::AtkValue,
    gval: *mut glib::gobject_ffi::GValue,
) {
    let v = get_node_data(val_obj as *mut atk::ffi::AtkObject)
        .and_then(|(s, id)| {
            s.borrow()
                .records
                .get(&id)?
                .numeric_value
                .as_ref()
                .map(|x| x.0)
        })
        .unwrap_or(0.0);
    set_gvalue_double(gval, v);
}

unsafe extern "C" fn value_get_min(
    val_obj: *mut atk::ffi::AtkValue,
    gval: *mut glib::gobject_ffi::GValue,
) {
    let v = get_node_data(val_obj as *mut atk::ffi::AtkObject)
        .and_then(|(s, id)| {
            s.borrow()
                .records
                .get(&id)?
                .numeric_value
                .as_ref()
                .map(|x| x.1)
        })
        .unwrap_or(0.0);
    set_gvalue_double(gval, v);
}

unsafe extern "C" fn value_get_max(
    val_obj: *mut atk::ffi::AtkValue,
    gval: *mut glib::gobject_ffi::GValue,
) {
    let v = get_node_data(val_obj as *mut atk::ffi::AtkObject)
        .and_then(|(s, id)| {
            s.borrow()
                .records
                .get(&id)?
                .numeric_value
                .as_ref()
                .map(|x| x.2)
        })
        .unwrap_or(100.0);
    set_gvalue_double(gval, v);
}

unsafe extern "C" fn value_get_range(val_obj: *mut atk::ffi::AtkValue) -> *mut atk::ffi::AtkRange {
    let (min_v, max_v) = get_node_data(val_obj as *mut atk::ffi::AtkObject)
        .and_then(|(s, id)| {
            s.borrow()
                .records
                .get(&id)?
                .numeric_value
                .as_ref()
                .map(|x| (x.1, x.2))
        })
        .unwrap_or((0.0, 100.0));
    atk::ffi::atk_range_new(min_v, max_v, ptr::null())
}

unsafe extern "C" fn value_increment(val: *mut atk::ffi::AtkValue) -> c_double {
    get_node_data(val as *mut atk::ffi::AtkObject)
        .and_then(|(store, id)| Some(store.borrow().records.get(&id)?.value_step))
        .unwrap_or(0.0)
}

unsafe fn dispatch_value(val: *mut atk::ffi::AtkValue, value: f64) -> bool {
    let dispatch = get_node_data(val as *mut atk::ffi::AtkObject).and_then(|(store, id)| {
        let store = store.borrow();
        let record = store.records.get(&id)?;
        let target = record.control_id.clone()?;
        record
            .can_set_value
            .then(|| (store.on_action.clone(), target))
    });
    if let Some((callback, target)) = dispatch {
        callback(
            Action::SetValue,
            target,
            Some(ActionData::NumericValue(value)),
        );
        true
    } else {
        false
    }
}

unsafe extern "C" fn value_set(val: *mut atk::ffi::AtkValue, value: c_double) {
    dispatch_value(val, value);
}

unsafe extern "C" fn value_set_current(
    val: *mut atk::ffi::AtkValue,
    value: *const glib::gobject_ffi::GValue,
) -> glib::ffi::gboolean {
    if value.is_null() || (*value).g_type != glib::gobject_ffi::G_TYPE_DOUBLE {
        return 0;
    }
    dispatch_value(val, glib::gobject_ffi::g_value_get_double(value)).into()
}

unsafe extern "C" fn value_iface_init(iface: *mut c_void, _iface_data: *mut c_void) {
    let iface = iface as *mut atk::ffi::AtkValueIface;
    (*iface).get_value_and_text = Some(value_get_value_and_text);
    (*iface).get_increment = Some(value_increment);
    (*iface).set_value = Some(value_set);
    (*iface).set_current_value = Some(value_set_current);
    (*iface).get_current_value = Some(value_get_current);
    (*iface).get_minimum_value = Some(value_get_min);
    (*iface).get_maximum_value = Some(value_get_max);
    (*iface).get_range = Some(value_get_range);
}

// ---- AtkComponent implementation ----

unsafe extern "C" fn component_get_extents(
    comp: *mut atk::ffi::AtkComponent,
    x: *mut c_int,
    y: *mut c_int,
    width: *mut c_int,
    height: *mut c_int,
    coord_type: atk::ffi::AtkCoordType,
) {
    let mut rx = 0;
    let mut ry = 0;
    let mut rw = 0;
    let mut rh = 0;
    if let Some((store, id)) = get_node_data(comp as *mut atk::ffi::AtkObject) {
        let borrow = store.borrow();
        if let Some(rec) = borrow.records.get(&id) {
            let scale = borrow.scale.max(1.0);
            let mut ox = 0;
            let mut oy = 0;
            if coord_type == atk::ffi::ATK_XY_SCREEN {
                if let Some(widget) = borrow.widget.upgrade() {
                    if let Some(gdk_win) = widget.window() {
                        let (_, wx, wy) = gdk_win.origin();
                        ox = wx;
                        oy = wy;
                    }
                }
            }
            rx = ox + (rec.bounds_px.x0 / scale).round() as c_int;
            ry = oy + (rec.bounds_px.y0 / scale).round() as c_int;
            rw = ((rec.bounds_px.x1 - rec.bounds_px.x0) / scale)
                .round()
                .max(0.0) as c_int;
            rh = ((rec.bounds_px.y1 - rec.bounds_px.y0) / scale)
                .round()
                .max(0.0) as c_int;
        }
    }
    if !x.is_null() {
        *x = rx;
    }
    if !y.is_null() {
        *y = ry;
    }
    if !width.is_null() {
        *width = rw;
    }
    if !height.is_null() {
        *height = rh;
    }
}

unsafe extern "C" fn component_grab_focus(
    comp: *mut atk::ffi::AtkComponent,
) -> glib::ffi::gboolean {
    if let Some((store, id)) = get_node_data(comp as *mut atk::ffi::AtkObject) {
        let dispatch = {
            let borrow = store.borrow();
            borrow
                .records
                .get(&id)
                .and_then(|rec| Some((borrow.on_action.clone(), rec.control_id.clone()?)))
        };
        if let Some((cb, ctrl)) = dispatch {
            cb(Action::Focus, ctrl, None);
            return 1;
        }
    }
    0
}

unsafe extern "C" fn component_iface_init(iface: *mut c_void, _iface_data: *mut c_void) {
    let iface = iface as *mut atk::ffi::AtkComponentIface;
    (*iface).get_extents = Some(component_get_extents);
    (*iface).grab_focus = Some(component_grab_focus);
}

fn register_atk_node_type(name: &'static CStr, with_value: bool) -> glib::ffi::GType {
    unsafe {
        let gtype = glib::gobject_ffi::g_type_register_static_simple(
            atk::ffi::atk_object_get_type(),
            name.as_ptr(),
            std::mem::size_of::<atk::ffi::AtkObjectClass>() as c_uint,
            Some(node_class_init),
            std::mem::size_of::<atk::ffi::AtkObject>() as c_uint,
            None,
            0,
        );
        let action_info = glib::gobject_ffi::GInterfaceInfo {
            interface_init: Some(action_iface_init),
            interface_finalize: None,
            interface_data: ptr::null_mut(),
        };
        glib::gobject_ffi::g_type_add_interface_static(
            gtype,
            atk::ffi::atk_action_get_type(),
            &action_info,
        );
        if with_value {
            let value_info = glib::gobject_ffi::GInterfaceInfo {
                interface_init: Some(value_iface_init),
                interface_finalize: None,
                interface_data: ptr::null_mut(),
            };
            glib::gobject_ffi::g_type_add_interface_static(
                gtype,
                atk::ffi::atk_value_get_type(),
                &value_info,
            );
        }
        let comp_info = glib::gobject_ffi::GInterfaceInfo {
            interface_init: Some(component_iface_init),
            interface_finalize: None,
            interface_data: ptr::null_mut(),
        };
        glib::gobject_ffi::g_type_add_interface_static(
            gtype,
            atk::ffi::atk_component_get_type(),
            &comp_info,
        );
        gtype
    }
}

fn qp_atk_node_type(with_value: bool) -> glib::ffi::GType {
    if with_value {
        static VALUE_TYPE: OnceLock<glib::ffi::GType> = OnceLock::new();
        *VALUE_TYPE.get_or_init(|| register_atk_node_type(c"QuotaPacerAtkValueNode", true))
    } else {
        static PLAIN_TYPE: OnceLock<glib::ffi::GType> = OnceLock::new();
        *PLAIN_TYPE.get_or_init(|| register_atk_node_type(c"QuotaPacerAtkNode", false))
    }
}

fn create_atk_node(store: &SharedTreeStore, node_id: NodeId, with_value: bool) -> AtkNodeHandle {
    unsafe {
        let raw =
            glib::gobject_ffi::g_object_new(qp_atk_node_type(with_value), ptr::null::<c_char>())
                as *mut atk::ffi::AtkObject;
        let qdata = Box::new(NodeQData {
            store: Rc::clone(store),
            node_id,
        });
        glib::gobject_ffi::g_object_set_qdata_full(
            raw as *mut glib::gobject_ffi::GObject,
            node_quark(),
            Box::into_raw(qdata) as *mut c_void,
            Some(drop_box::<NodeQData>),
        );
        AtkNodeHandle::new(raw, with_value)
    }
}

// ============================================================================
// 5. AccessKit -> ATK mapping and public `LinuxWindowA11y` handle
// ============================================================================

fn map_role(node: &Node) -> atk::ffi::AtkRole {
    match node.role() {
        Role::Window => atk::ffi::ATK_ROLE_PANEL,
        Role::Dialog => atk::ffi::ATK_ROLE_DIALOG,
        Role::AlertDialog => atk::ffi::ATK_ROLE_ALERT,
        Role::ComboBox => atk::ffi::ATK_ROLE_COMBO_BOX,
        Role::ListBox => atk::ffi::ATK_ROLE_LIST_BOX,
        Role::ListBoxOption => atk::ffi::ATK_ROLE_LIST_ITEM,
        Role::Slider => atk::ffi::ATK_ROLE_SLIDER,
        Role::ScrollView => atk::ffi::ATK_ROLE_SCROLL_PANE,
        Role::ScrollBar => atk::ffi::ATK_ROLE_SCROLL_BAR,
        Role::CheckBox => atk::ffi::ATK_ROLE_CHECK_BOX,
        Role::Switch => atk::ffi::ATK_ROLE_TOGGLE_BUTTON,
        Role::Heading => atk::ffi::ATK_ROLE_HEADING,
        Role::Image => atk::ffi::ATK_ROLE_IMAGE,
        Role::Toolbar => atk::ffi::ATK_ROLE_TOOL_BAR,
        Role::Button => {
            if node.toggled().is_some() {
                atk::ffi::ATK_ROLE_TOGGLE_BUTTON
            } else {
                atk::ffi::ATK_ROLE_PUSH_BUTTON
            }
        }
        Role::Group => atk::ffi::ATK_ROLE_PANEL,
        Role::Label => atk::ffi::ATK_ROLE_LABEL,
        Role::Tooltip => atk::ffi::ATK_ROLE_TOOL_TIP,
        _ => atk::ffi::ATK_ROLE_PANEL,
    }
}

fn to_cstring_sanitized(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_else(|_| CString::new("").unwrap())
}

fn build_record(
    node: &Node,
    parent_id: NodeId,
    index_in_parent: usize,
    focused: bool,
    control_id: Option<ControlId>,
) -> AtkNodeRecord {
    let role = map_role(node);
    // Labels carry their text in `value` (matching Windows UIA); other roles carry their name in `label`.
    let (name_str, desc_str) = match node.role() {
        Role::Label => {
            let n = node.value().or_else(|| node.label()).unwrap_or_default();
            (n, "")
        }
        _ => {
            let n = node.label().unwrap_or_default();
            let d = node
                .description()
                .or_else(|| node.value())
                .unwrap_or_default();
            (n, d)
        }
    };

    let mut actions = Vec::new();
    if node.supports_action(Action::Click) {
        actions.push(ActionEntry {
            action: Action::Click,
            name: c"click",
        });
    }
    if node.supports_action(Action::Expand) {
        actions.push(ActionEntry {
            action: Action::Expand,
            name: c"expand",
        });
    }
    if node.supports_action(Action::Collapse) {
        actions.push(ActionEntry {
            action: Action::Collapse,
            name: c"collapse",
        });
    }

    let numeric_value = node.numeric_value().map(|v| {
        (
            v,
            node.min_numeric_value().unwrap_or(0.0),
            node.max_numeric_value().unwrap_or(100.0),
            to_cstring_sanitized(node.value().unwrap_or("")),
        )
    });

    AtkNodeRecord {
        name: to_cstring_sanitized(name_str),
        description: to_cstring_sanitized(desc_str),
        role,
        children: node.children().to_vec(),
        parent_id,
        index_in_parent: index_in_parent as c_int,
        bounds_px: node.bounds().unwrap_or(Rect {
            x0: 0.0,
            y0: 0.0,
            x1: 0.0,
            y1: 0.0,
        }),
        disabled: node.is_disabled(),
        focusable: node.supports_action(Action::Focus),
        focused,
        toggled: node.toggled().map(|t| t == Toggled::True),
        expanded: node.is_expanded(),
        selected: node.is_selected(),
        modal: node.is_modal(),
        value_step: node.numeric_value_step().unwrap_or(0.0),
        can_set_value: node.supports_action(Action::SetValue) && !node.is_disabled(),
        live: matches!(node.live(), Some(Live::Polite | Live::Assertive)),
        numeric_value,
        actions,
        control_id,
    }
}

/// Main-thread GTK3 ATK accessibility bridge attached to a `QpDrawingArea`.
pub struct LinuxWindowA11y {
    store: SharedTreeStore,
    _canvas_ref: atk::Object,
}

impl LinuxWindowA11y {
    pub fn attach(
        drawing_area: &QpDrawingArea,
        initial_title: &str,
        on_action: A11yControlActionCallback,
    ) -> Option<Self> {
        Self::attach_with_data(
            drawing_area,
            initial_title,
            std::sync::Arc::new(move |action, control, _| on_action(action, control)),
        )
    }

    pub fn attach_with_data(
        drawing_area: &QpDrawingArea,
        initial_title: &str,
        on_action: A11yActionWithData,
    ) -> Option<Self> {
        let widget = drawing_area.upcast_ref::<gtk::Widget>();
        let accessible = widget.accessible()?;
        let canvas_ptr: *mut atk::ffi::AtkObject = accessible.to_glib_none().0;

        let store = Rc::new(RefCell::new(AtkTreeStore {
            canvas_ptr,
            widget: widget.downgrade(),
            scale: f64::from(widget.scale_factor().max(1)),
            root_name: to_cstring_sanitized(initial_title),
            root_role: atk::ffi::ATK_ROLE_PANEL,
            root_children: Vec::new(),
            records: HashMap::new(),
            handles: HashMap::new(),
            on_action,
            control_node_ids: ControlNodeIds::default(),
        }));

        unsafe {
            let qdata = Box::new(CanvasQData {
                store: Rc::clone(&store),
            });
            glib::gobject_ffi::g_object_set_qdata_full(
                canvas_ptr as *mut glib::gobject_ffi::GObject,
                canvas_quark(),
                Box::into_raw(qdata) as *mut c_void,
                Some(drop_box::<CanvasQData>),
            );
        }

        Some(Self {
            store,
            _canvas_ref: accessible,
        })
    }

    pub fn update(&mut self, snapshot: A11yTreeSnapshot, scale: f64) {
        let mut st = self.store.borrow_mut();
        let snapshot = st.control_node_ids.remap(snapshot);
        st.scale = scale.max(1.0);

        let focus_id = snapshot.tree.focus;
        let node_map: HashMap<NodeId, &Node> =
            snapshot.tree.nodes.iter().map(|(id, n)| (*id, n)).collect();

        // Build parent + sibling-index table from tree children.
        let mut parent_info: HashMap<NodeId, (NodeId, usize)> = HashMap::new();
        for (pid, pnode) in &snapshot.tree.nodes {
            for (idx, &cid) in pnode.children().iter().enumerate() {
                parent_info.insert(cid, (*pid, idx));
            }
        }

        if let Some(root) = node_map.get(&ROOT_NODE_ID) {
            st.root_name = to_cstring_sanitized(root.label().unwrap_or("QuotaPacer"));
            st.root_role = map_role(root);
            st.root_children = root.children().to_vec();
        } else {
            st.root_children.clear();
        }

        let mut next_records: HashMap<NodeId, AtkNodeRecord> =
            HashMap::with_capacity(snapshot.tree.nodes.len());
        for (id, node) in &snapshot.tree.nodes {
            if *id == ROOT_NODE_ID {
                continue;
            }
            let (parent_id, index_in_parent) =
                parent_info.get(id).copied().unwrap_or((ROOT_NODE_ID, 0));
            let ctrl = snapshot.control_map.get(id).cloned();
            next_records.insert(
                *id,
                build_record(node, parent_id, index_in_parent, *id == focus_id, ctrl),
            );
        }

        // Reuse existing `QpAtkNode` handles for surviving NodeIds (when value-interface kind matches);
        // retire removed ones cleanly.
        let mut old_handles = std::mem::take(&mut st.handles);
        let mut next_handles: HashMap<NodeId, AtkNodeHandle> =
            HashMap::with_capacity(next_records.len());
        let missing_ids: Vec<(NodeId, bool)> = next_records
            .iter()
            .filter_map(|(&id, rec)| {
                let wants_value = rec.numeric_value.is_some();
                if let Some(existing) = old_handles.remove(&id) {
                    if existing.has_value == wants_value {
                        next_handles.insert(id, existing);
                        return None;
                    }
                    // Value-interface kind changed; let `existing` drop and recreate with matching GType.
                }
                Some((id, wants_value))
            })
            .collect();

        let previous_records = std::mem::replace(&mut st.records, next_records);
        drop(st);

        // Create GObjects outside `borrow_mut` in case ATK inspects during construction.
        let mut created = Vec::with_capacity(missing_ids.len());
        for (id, with_value) in missing_ids {
            created.push((id, create_atk_node(&self.store, id, with_value)));
        }

        let mut st = self.store.borrow_mut();
        for (id, handle) in created {
            next_handles.insert(id, handle);
        }
        st.handles = next_handles;
        let events = if snapshot
            .control_map
            .values()
            .any(|control| matches!(control, ControlId::Settings(_)))
        {
            collect_settings_events(&st, &previous_records)
        } else {
            Vec::new()
        };
        drop(st);
        for event in events {
            event.emit();
        }
        // `old_handles` drops here, calling `g_object_unref` on every retired node cleanly.
        drop(old_handles);
    }

    pub fn clear(&mut self) {
        let mut st = self.store.borrow_mut();
        st.root_children.clear();
        st.records.clear();
        let old_handles = std::mem::take(&mut st.handles);
        drop(st);
        drop(old_handles);
    }
}

struct SettingsAtkEvent {
    node: atk::Object,
    focus: Option<bool>,
    checked: Option<bool>,
    expanded: Option<bool>,
    selected: Option<bool>,
    changed_value: bool,
    announce: bool,
}

impl SettingsAtkEvent {
    fn emit(self) {
        for (state, value) in [
            (atk::ffi::ATK_STATE_FOCUSED, self.focus),
            (atk::ffi::ATK_STATE_CHECKED, self.checked),
            (atk::ffi::ATK_STATE_EXPANDED, self.expanded),
            (atk::ffi::ATK_STATE_SELECTED, self.selected),
        ] {
            if let Some(value) = value {
                unsafe {
                    atk::ffi::atk_object_notify_state_change(
                        self.node.to_glib_none().0,
                        state as u64,
                        value.into(),
                    );
                }
            }
        }
        if self.changed_value {
            self.node.notify("accessible-value");
        }
        if self.announce {
            self.node.notify("accessible-name");
            self.node.emit_by_name::<()>("visible-data-changed", &[]);
        }
    }
}

fn collect_settings_events(
    store: &AtkTreeStore,
    previous: &HashMap<NodeId, AtkNodeRecord>,
) -> Vec<SettingsAtkEvent> {
    store
        .records
        .iter()
        .filter_map(|(id, record)| {
            let old = previous.get(id);
            let focus =
                (old.is_some_and(|r| r.focused) != record.focused).then_some(record.focused);
            let checked = record
                .toggled
                .filter(|&value| old.and_then(|r| r.toggled) != Some(value));
            let expanded = record
                .expanded
                .filter(|&value| old.and_then(|r| r.expanded) != Some(value));
            let selected = record
                .selected
                .filter(|&value| old.and_then(|r| r.selected) != Some(value));
            let changed_value = old.is_some_and(|old| old.numeric_value != record.numeric_value);
            let announce = record.live
                && !record.name.as_bytes().is_empty()
                && old.is_none_or(|old| old.name != record.name);
            if focus.is_none()
                && checked.is_none()
                && expanded.is_none()
                && selected.is_none()
                && !changed_value
                && !announce
            {
                return None;
            }
            let node = unsafe { from_glib_none(store.handles.get(id)?.as_ptr()) };
            Some(SettingsAtkEvent {
                node,
                focus,
                checked,
                expanded,
                selected,
                changed_value,
                announce,
            })
        })
        .collect()
}

impl Drop for LinuxWindowA11y {
    fn drop(&mut self) {
        // Node qdata holds a reference to the store. Release owned handles
        // when the host goes away even if the canvas has no AT-SPI client.
        self.clear();
    }
}
