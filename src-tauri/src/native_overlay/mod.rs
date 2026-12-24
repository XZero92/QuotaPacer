//! Native overlay renderer shared between Windows, Linux, and macOS.
//!
//! Platform-independent geometry, CPU painting (`tiny-skia` + `cosmic-text`),
//! micro-transitions, AccessKit tree construction, tooltip scheduling, and popover
//! state live in the common submodules; OS-specific presentation, input, and window
//! hosts live in `windows` / `win_layered`, `linux` / `gtk_presenter` / `gtk_layer_shell`
//! / `linux_a11y` / `linux_popover` / `linux_tooltip`, and `macos` / `mac_surface`
//! / `macos_popover` / `macos_tooltip`.

pub mod a11y;
pub mod layout;
pub mod painter;
pub mod popover;
pub mod state;
pub mod tooltip;
pub mod transitions;

#[cfg(windows)]
pub mod win_layered;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(target_os = "linux")]
pub mod file_portal;
#[cfg(target_os = "linux")]
pub mod gtk_layer_shell;
#[cfg(target_os = "linux")]
pub mod gtk_presenter;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub mod linux_a11y;
#[cfg(target_os = "linux")]
pub mod linux_popover;
#[cfg(target_os = "linux")]
pub mod linux_tooltip;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "macos")]
pub mod mac_surface;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub mod macos_popover;
#[cfg(target_os = "macos")]
pub mod macos_tooltip;
#[cfg(target_os = "macos")]
pub use macos::*;
