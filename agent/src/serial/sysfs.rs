//! USB identity of a serial port, read straight from sysfs.
//!
//! The agent container maps only the device node and has no `/run/udev`, so udev knows nothing
//! about the adapter. sysfs still does. Without vendor, product and serial number the reconnect
//! identity check would accept any device that takes over the port name, which is routine on
//! Linux after a reboot, so they are read here instead.

use std::fs;
use std::path::{Component, Path};

/// What identifies a USB serial adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbIdentity {
    pub vendor_id: u16,
    pub product_id: u16,
    /// `None` when the adapter reports no serial number or a blank one, as many cheap adapters do.
    pub serial: Option<String>,
    /// The product string, or the manufacturer when there is no product. Empty when neither is
    /// present.
    pub description: String,
}

/// How far above the tty node the USB device may sit. A USB serial converter's tty is two levels
/// below it and a CDC ACM tty one level, so this is generous.
const MAX_LEVELS: usize = 6;

/// Reads the identity of the tty `short_name` (`ttyUSB0`) under the sysfs mount `sys_root`.
///
/// Walks up from `class/tty/<name>/device` to the first ancestor that carries `idVendor` and
/// `idProduct`, which is the USB device itself. Returns `None` for a port with no USB parent, a
/// name that is not a single plain path component, or anything unreadable. The walk never leaves
/// `sys_root`.
pub fn usb_identity(sys_root: &Path, short_name: &str) -> Option<UsbIdentity> {
    if !is_plain_name(short_name) {
        return None;
    }
    let root = sys_root.canonicalize().ok()?;
    let device = root
        .join("class/tty")
        .join(short_name)
        .join("device")
        .canonicalize()
        .ok()?;
    if !device.starts_with(&root) {
        return None;
    }
    device
        .ancestors()
        .take(MAX_LEVELS + 1)
        .take_while(|dir| dir.starts_with(&root) && *dir != root.as_path())
        .find_map(read_usb_device)
}

fn is_plain_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    ) && !name.contains(['/', '\\'])
}

fn read_usb_device(dir: &Path) -> Option<UsbIdentity> {
    let vendor_id = read_hex(dir, "idVendor")?;
    let product_id = read_hex(dir, "idProduct")?;
    let serial = read_trimmed(dir, "serial").filter(|serial| !serial.is_empty());
    let description = read_trimmed(dir, "product")
        .filter(|product| !product.is_empty())
        .or_else(|| read_trimmed(dir, "manufacturer"))
        .unwrap_or_default();
    Some(UsbIdentity {
        vendor_id,
        product_id,
        serial,
        description,
    })
}

/// sysfs attributes are tiny. Anything larger than this is not one, so it is not read whole.
const MAX_ATTRIBUTE_BYTES: u64 = 4096;

fn read_trimmed(dir: &Path, file: &str) -> Option<String> {
    let path = dir.join(file);
    if fs::metadata(&path).ok()?.len() > MAX_ATTRIBUTE_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    Some(text.trim().to_string())
}

fn read_hex(dir: &Path, file: &str) -> Option<u16> {
    u16::from_str_radix(&read_trimmed(dir, file)?, 16).ok()
}
