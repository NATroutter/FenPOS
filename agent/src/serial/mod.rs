//! The path from a finished payload to a printer.

pub mod bounded;
pub mod chunked;
pub mod handler;
pub mod manager;
#[cfg(target_os = "linux")]
pub mod platform_linux;
#[cfg(windows)]
pub mod platform_windows;
pub mod port;
pub mod sysfs;
pub mod system;
#[cfg(target_os = "linux")]
pub mod usb_linux;
