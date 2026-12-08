//! Work owned by the native settings window. Each thread exits when its job is
//! finished, so opening the window cannot start a process-lifetime executor.

use std::io;
use std::sync::{Arc, Mutex};

/// Run a job once and deliver its result, including failure to start the thread.
/// Completion runs on the worker (or on the caller if the thread cannot start).
pub(super) fn spawn<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
    complete: impl FnOnce(io::Result<T>) + Send + 'static,
) {
    let complete = Arc::new(Mutex::new(Some(complete)));
    let worker_complete = Arc::clone(&complete);
    let result = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let result = work();
            let callback = worker_complete.lock().unwrap().take();
            if let Some(callback) = callback {
                callback(Ok(result));
            }
        });
    if let Err(error) = result {
        let callback = complete.lock().unwrap().take();
        if let Some(callback) = callback {
            callback(Err(error));
        }
    }
}
