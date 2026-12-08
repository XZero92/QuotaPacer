//! Opens a file through the XDG Desktop Portal `FileChooser` interface, so the
//! desktop's own dialog (GNOME, KDE, ...) runs in the portal service instead of
//! inside QuotaPacer. GTK3's `FileChooserNative` only uses the portal inside
//! Flatpak/Snap or with `GTK_USE_PORTAL=1`; otherwise it builds an in-process
//! `GtkFileChooserDialog`, which stays the fallback when no portal answers.
//!
//! Everything runs on the GTK main thread through GIO's asynchronous D-Bus API,
//! so no extra runtime or thread outlives the dialog. Backend-specific GDK
//! functions are looked up at run time, so builds without the X11 or Wayland
//! backend still link.

use gtk::gio;
use gtk::glib;
use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::ffi::{c_void, CStr};
use std::os::raw::{c_char, c_ulong};
use std::path::PathBuf;
use std::rc::Rc;

const PORTAL_BUS_NAME: &str = "org.freedesktop.portal.Desktop";
const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
const FILE_CHOOSER_INTERFACE: &str = "org.freedesktop.portal.FileChooser";
const REQUEST_INTERFACE: &str = "org.freedesktop.portal.Request";

/// What the caller learns about a portal request.
#[derive(Debug, PartialEq, Eq)]
pub enum PortalResult {
    /// The portal showed its dialog; `None` means cancelled or no local path.
    Answered(Option<PathBuf>),
    /// No portal could take the request; nothing was shown, so fall back.
    Unavailable,
}

/// The request object path the portal uses for `handle_token`
/// (`/org/freedesktop/portal/desktop/request/SENDER/TOKEN`, where SENDER is the
/// unique bus name without the leading `:` and with `.` replaced by `_`).
pub fn request_path(unique_name: &str, token: &str) -> String {
    let sender = unique_name.trim_start_matches(':').replace('.', "_");
    format!("{PORTAL_OBJECT_PATH}/request/{sender}/{token}")
}

/// Reads the `Response(u response, a{sv} results)` signal: code 0 is success,
/// 1 cancelled by the user, 2 ended another way. Only `file://` URIs map to a path.
pub fn path_from_response(parameters: &glib::Variant) -> Option<PathBuf> {
    if parameters.n_children() < 2 || parameters.child_value(0).get::<u32>() != Some(0) {
        return None;
    }
    let results = glib::VariantDict::new(Some(&parameters.child_value(1)));
    let uris = results
        .lookup_value("uris", Some(glib::VariantTy::STRING_ARRAY))?
        .get::<Vec<String>>()?;
    let uri = uris.into_iter().next()?;
    if !uri.starts_with("file://") {
        return None;
    }
    gio::File::for_uri(&uri).path()
}

fn next_token() -> String {
    thread_local! {
        static COUNTER: Cell<u64> = const { Cell::new(0) };
    }
    let index = COUNTER.with(|counter| {
        let next = counter.get() + 1;
        counter.set(next);
        next
    });
    format!("quotapacer_{}_{}", std::process::id(), index)
}

type XidFn = unsafe extern "C" fn(*mut gdk::ffi::GdkWindow) -> c_ulong;
type ExportedFn =
    unsafe extern "C" fn(*mut gdk::ffi::GdkWindow, *const c_char, glib::ffi::gpointer);
type ExportFn = unsafe extern "C" fn(
    *mut gdk::ffi::GdkWindow,
    Option<ExportedFn>,
    glib::ffi::gpointer,
    glib::ffi::GDestroyNotify,
) -> glib::ffi::gboolean;
type UnexportFn = unsafe extern "C" fn(*mut gdk::ffi::GdkWindow);

/// Looks up a GDK function already loaded into the process.
fn gdk_symbol(name: &CStr) -> Option<*mut c_void> {
    let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!symbol.is_null()).then_some(symbol)
}

type ExportSlot = RefCell<Option<Box<dyn FnOnce(String)>>>;

unsafe extern "C" fn exported_handle_ready(
    _window: *mut gdk::ffi::GdkWindow,
    handle: *const c_char,
    user_data: glib::ffi::gpointer,
) {
    let slot = &*(user_data as *const ExportSlot);
    let handle = if handle.is_null() {
        String::new()
    } else {
        CStr::from_ptr(handle).to_string_lossy().into_owned()
    };
    if let Some(ready) = slot.borrow_mut().take() {
        ready(handle);
    }
}

unsafe extern "C" fn drop_export_slot(user_data: glib::ffi::gpointer) {
    drop(Box::from_raw(user_data as *mut ExportSlot));
}

/// A parent-window identifier for the portal (`x11:XID` or `wayland:HANDLE`).
/// The Wayland handle comes from xdg-foreign and is unexported on drop.
struct ParentHandle {
    identifier: String,
    exported: Option<gdk::Window>,
}

impl ParentHandle {
    fn none() -> Self {
        Self {
            identifier: String::new(),
            exported: None,
        }
    }
}

impl Drop for ParentHandle {
    fn drop(&mut self) {
        let Some(window) = self.exported.take() else {
            return;
        };
        if let Some(unexport) = gdk_symbol(c"gdk_wayland_window_unexport_handle") {
            unsafe {
                let unexport = std::mem::transmute::<*mut c_void, UnexportFn>(unexport);
                unexport(window.to_glib_none().0);
            }
        }
    }
}

/// Resolves the parent identifier, asynchronously on Wayland. An empty
/// identifier (unrealised window, unknown backend, no xdg-foreign) still opens
/// the dialog; it just is not attached to the parent window.
fn with_parent_handle(parent: &gtk::Window, ready: impl FnOnce(ParentHandle) + 'static) {
    let Some(window) = parent.window() else {
        ready(ParentHandle::none());
        return;
    };
    let backend = window.display().type_().name().to_string();
    match backend.as_str() {
        "GdkX11Display" => {
            let Some(get_xid) = gdk_symbol(c"gdk_x11_window_get_xid") else {
                ready(ParentHandle::none());
                return;
            };
            let xid = unsafe {
                let get_xid = std::mem::transmute::<*mut c_void, XidFn>(get_xid);
                get_xid(window.to_glib_none().0)
            };
            ready(ParentHandle {
                identifier: format!("x11:{xid:x}"),
                exported: None,
            });
        }
        "GdkWaylandDisplay" => {
            let Some(export) = gdk_symbol(c"gdk_wayland_window_export_handle") else {
                ready(ParentHandle::none());
                return;
            };
            let ready = Rc::new(RefCell::new(Some(ready)));
            let on_handle = {
                let ready = Rc::clone(&ready);
                let window = window.clone();
                move |handle: String| {
                    if let Some(ready) = ready.borrow_mut().take() {
                        ready(if handle.is_empty() {
                            ParentHandle::none()
                        } else {
                            ParentHandle {
                                identifier: format!("wayland:{handle}"),
                                exported: Some(window),
                            }
                        });
                    }
                }
            };
            let slot: Box<ExportSlot> = Box::new(RefCell::new(Some(Box::new(on_handle))));
            let accepted = unsafe {
                let export = std::mem::transmute::<*mut c_void, ExportFn>(export);
                export(
                    window.to_glib_none().0,
                    Some(exported_handle_ready),
                    Box::into_raw(slot) as glib::ffi::gpointer,
                    Some(drop_export_slot),
                )
            };
            if accepted == glib::ffi::GFALSE {
                if let Some(ready) = ready.borrow_mut().take() {
                    ready(ParentHandle::none());
                }
            }
        }
        _ => ready(ParentHandle::none()),
    }
}

/// One `OpenFile` request. The D-Bus `Response` subscription holds the only
/// long-lived strong reference, and `finish` drops it by unsubscribing.
struct Request {
    connection: gio::DBusConnection,
    parent_window: gtk::Window,
    path: RefCell<String>,
    subscription: RefCell<Option<gio::SignalSubscriptionId>>,
    destroy_handler: RefCell<Option<glib::SignalHandlerId>>,
    parent_handle: RefCell<Option<ParentHandle>>,
    done: RefCell<Option<Completion>>,
}

type Completion = Box<dyn FnOnce(PortalResult)>;

impl Request {
    fn finish(&self, result: PortalResult) {
        let Some(done) = self.done.borrow_mut().take() else {
            return;
        };
        if let Some(id) = self.subscription.borrow_mut().take() {
            self.connection.signal_unsubscribe(id);
        }
        if let Some(handler) = self.destroy_handler.borrow_mut().take() {
            self.parent_window.disconnect(handler);
        }
        self.parent_handle.borrow_mut().take();
        done(result);
    }

    fn subscribe(self: &Rc<Self>, path: &str) {
        if let Some(id) = self.subscription.borrow_mut().take() {
            self.connection.signal_unsubscribe(id);
        }
        *self.path.borrow_mut() = path.to_string();
        let request = Rc::clone(self);
        let id = self.connection.signal_subscribe(
            None,
            Some(REQUEST_INTERFACE),
            Some("Response"),
            Some(path),
            None,
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, parameters| {
                request.finish(PortalResult::Answered(path_from_response(parameters)));
            },
        );
        *self.subscription.borrow_mut() = Some(id);
    }

    /// Closes a dialog that is still open because its parent went away.
    fn close(&self) {
        if self.done.borrow().is_none() {
            return;
        }
        let path = self.path.borrow().clone();
        self.connection.call(
            Some(PORTAL_BUS_NAME),
            &path,
            REQUEST_INTERFACE,
            "Close",
            None,
            None,
            gio::DBusCallFlags::NONE,
            -1,
            None::<&gio::Cancellable>,
            |_| {},
        );
        self.finish(PortalResult::Answered(None));
    }
}

/// Asks the portal to show its "open file" dialog for `parent`. `done` runs
/// exactly once on the GTK main thread.
pub fn open_file(parent: &gtk::Window, title: &str, done: impl FnOnce(PortalResult) + 'static) {
    let parent = parent.clone();
    let title = title.to_string();
    gio::bus_get(
        gio::BusType::Session,
        None::<&gio::Cancellable>,
        move |connection| {
            let Some((connection, unique_name)) = connection
                .ok()
                .and_then(|connection| connection.unique_name().map(|name| (connection, name)))
            else {
                done(PortalResult::Unavailable);
                return;
            };
            with_parent_handle(&parent.clone(), move |handle| {
                let token = next_token();
                let identifier = handle.identifier.clone();
                let request = Rc::new(Request {
                    connection: connection.clone(),
                    parent_window: parent.clone(),
                    path: RefCell::new(String::new()),
                    subscription: RefCell::new(None),
                    destroy_handler: RefCell::new(None),
                    parent_handle: RefCell::new(Some(handle)),
                    done: RefCell::new(Some(Box::new(done))),
                });
                // Subscribe before calling so a fast answer cannot be missed.
                request.subscribe(&request_path(&unique_name, &token));
                let closer = Rc::downgrade(&request);
                *request.destroy_handler.borrow_mut() = Some(parent.connect_destroy(move |_| {
                    if let Some(request) = closer.upgrade() {
                        request.close();
                    }
                }));

                let options = glib::VariantDict::new(None);
                options.insert_value("handle_token", &token.to_variant());
                options.insert_value("modal", &true.to_variant());
                options.insert_value("multiple", &false.to_variant());
                let parameters = glib::Variant::tuple_from_iter([
                    identifier.to_variant(),
                    title.to_variant(),
                    options.end(),
                ]);
                let reply = Rc::clone(&request);
                connection.call(
                    Some(PORTAL_BUS_NAME),
                    PORTAL_OBJECT_PATH,
                    FILE_CHOOSER_INTERFACE,
                    "OpenFile",
                    Some(&parameters),
                    Some(glib::VariantTy::new("(o)").expect("valid reply type")),
                    gio::DBusCallFlags::NONE,
                    -1,
                    None::<&gio::Cancellable>,
                    move |result| match result {
                        Ok(value) => {
                            // Portals older than `handle_token` pick their own path.
                            let handle = value.child_value(0).str().unwrap_or_default().to_string();
                            if !handle.is_empty()
                                && handle != *reply.path.borrow()
                                && reply.done.borrow().is_some()
                            {
                                reply.subscribe(&handle);
                            }
                        }
                        Err(_) => reply.finish(PortalResult::Unavailable),
                    },
                );
            });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_path_uses_the_sanitised_unique_name_and_token() {
        assert_eq!(
            request_path(":1.42", "quotapacer_7_1"),
            "/org/freedesktop/portal/desktop/request/1_42/quotapacer_7_1"
        );
    }

    fn response(code: u32, uris: &[&str]) -> glib::Variant {
        let results = glib::VariantDict::new(None);
        if !uris.is_empty() {
            let uris: Vec<String> = uris.iter().map(|uri| uri.to_string()).collect();
            results.insert_value("uris", &uris.to_variant());
        }
        glib::Variant::tuple_from_iter([code.to_variant(), results.end()])
    }

    #[test]
    fn successful_response_maps_the_first_file_uri_to_a_path() {
        assert_eq!(
            path_from_response(&response(0, &["file:///home/user/.local/bin/codex"])),
            Some(PathBuf::from("/home/user/.local/bin/codex"))
        );
        assert_eq!(
            path_from_response(&response(0, &["file:///tmp/%ED%95%9C%EA%B8%80/agy"])),
            Some(PathBuf::from("/tmp/한글/agy"))
        );
    }

    #[test]
    fn cancelled_other_and_non_local_responses_have_no_path() {
        assert_eq!(path_from_response(&response(1, &[])), None);
        assert_eq!(
            path_from_response(&response(2, &["file:///home/user/codex"])),
            None
        );
        assert_eq!(
            path_from_response(&response(0, &["sftp://host/codex"])),
            None
        );
        assert_eq!(path_from_response(&response(0, &[])), None);
    }

    #[test]
    fn tokens_are_unique_within_the_process() {
        assert_ne!(next_token(), next_token());
    }

    #[test]
    fn x11_and_wayland_gdk_functions_resolve_at_run_time() {
        // The app has GDK loaded through GTK; the test binary may not link it.
        let gdk = unsafe {
            libc::dlopen(
                c"libgdk-3.so.0".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_GLOBAL,
            )
        };
        assert!(!gdk.is_null());
        assert!(gdk_symbol(c"gdk_x11_window_get_xid").is_some());
        assert!(gdk_symbol(c"gdk_wayland_window_export_handle").is_some());
        assert!(gdk_symbol(c"gdk_wayland_window_unexport_handle").is_some());
    }
}
