//! USB identity of a serial port, read straight from sysfs.
//!
//! The agent container maps only the device node and has no `/run/udev`, so udev knows nothing
//! about the adapter. sysfs still does. Without vendor, product and serial number the reconnect
//! identity check would accept any device that takes over the port name, which is routine on
//! Linux after a reboot, so they are read here instead.

use std::fs;
use std::io::Read;
use std::path::{Component, Path};

use crate::enums::Connection;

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
pub fn usb_identity(sys_root: &Path, short_name: &str) -> Option<UsbIdentity> {
    usb_identity_in(sys_root, "tty", short_name)
}

/// Reads the identity of the device `short_name` in the sysfs class `class` (`tty` for a serial
/// port, `usbmisc` for a USB printer) under the mount `sys_root`.
///
/// Walks up from `class/<class>/<name>/device` to the first ancestor that carries `idVendor` and
/// `idProduct`, which is the USB device itself. Returns `None` for a device with no USB parent, a
/// name that is not a single plain path component, or anything unreadable. The walk never leaves
/// `sys_root`.
pub fn usb_identity_in(sys_root: &Path, class: &str, short_name: &str) -> Option<UsbIdentity> {
    if !is_plain_name(short_name) || !is_plain_name(class) {
        return None;
    }
    let root = sys_root.canonicalize().ok()?;
    let device = root
        .join("class")
        .join(class)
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

/// Whether the tty `name` is a UART slot the kernel registered with no hardware behind it. Such a
/// slot has a driver and a node, but its `type` attribute reads 0. A tty with no `type` file is
/// not judged, because only serial ports have one.
pub fn is_phantom_uart(sys_root: &Path, name: &str) -> bool {
    is_plain_name(name)
        && read_trimmed(&sys_root.join("class/tty").join(name), "type").as_deref() == Some("0")
}

/// Every tty under `sys_root/class/tty` that a driver has claimed and that has a node under
/// `dev_root`, sorted by name. A phantom UART is skipped.
///
/// A claimed device is real hardware, or at least a driver's idea of it, while the virtual
/// consoles and pseudo terminals in the same class have no driver behind them. A node is required
/// because only what has one can be opened, and a container sees only the nodes mapped into it.
pub fn bound_ttys(sys_root: &Path, dev_root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(sys_root.join("class/tty")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| is_plain_name(name))
        .filter(|name| {
            sys_root
                .join("class/tty")
                .join(name)
                .join("device/driver")
                .exists()
                && dev_root.join(name).exists()
                && !is_phantom_uart(sys_root, name)
        })
        .collect();
    names.sort();
    names
}

/// Every USB printer-class device under `sys_root/class/usbmisc` that has a node under
/// `dev_root/usb`, as `usb/lp0`, sorted.
///
/// The usbmisc class also holds other USB devices such as `hiddev0`, so only the `lp` names the
/// printer driver creates are taken. A node is required because only what has one can be opened,
/// and a container sees only the nodes mapped into it.
pub fn usb_printers(sys_root: &Path, dev_root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(sys_root.join("class/usbmisc")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| is_printer_name(name) && dev_root.join("usb").join(name).exists())
        .map(|name| format!("usb/{name}"))
        .collect();
    names.sort();
    names
}

/// Whether the port `name` is still attached: its node exists under `dev_root` and, when sysfs is
/// there to ask, its entry exists under `sys_root` as well.
///
/// The node alone is not enough. A node mapped into a container stays behind after the device is
/// unplugged, while the kernel removes the sysfs entry at once. When sysfs is not mounted or not
/// readable, the node is all there is to go on (see [`entry_present`]). A name of the wrong shape
/// for its kind is absent, so a configured string can never steer the check at another path.
pub fn node_present(sys_root: &Path, dev_root: &Path, name: &str, connection: Connection) -> bool {
    let (class, entry, node) = match connection {
        Connection::Serial if is_plain_name(name) => ("tty", name, dev_root.join(name)),
        Connection::UsbPrinter => match name.strip_prefix("usb/") {
            Some(short) if is_printer_name(short) => {
                ("usbmisc", short, dev_root.join("usb").join(short))
            }
            _ => return false,
        },
        Connection::Serial => return false,
    };
    node.exists() && entry_present(sys_root, class, entry)
}

/// Whether the USB printer `short_name` (`lp0`) still has its entry under `sys_root`. `true` when
/// sysfs is not there to ask, and `false` for a name that is not a printer's.
pub fn usb_printer_attached(sys_root: &Path, short_name: &str) -> bool {
    is_printer_name(short_name) && entry_present(sys_root, "usbmisc", short_name)
}

/// Whether `class/<class>/<entry>` exists under `sys_root`, or sysfs is not there to ask.
///
/// Whether sysfs is there is decided by `class/tty`, which always exists once sysfs is mounted.
/// The usbmisc class cannot be the probe, because kernels before 6.6 create it on demand and
/// remove it with the last printer.
fn entry_present(sys_root: &Path, class: &str, entry: &str) -> bool {
    !sys_root.join("class/tty").is_dir() || sys_root.join("class").join(class).join(entry).exists()
}

/// `lp` followed by one or more digits.
fn is_printer_name(name: &str) -> bool {
    name.strip_prefix("lp")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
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

/// The most read from one attribute. sysfs values are short, but sysfs reports every attribute as
/// a page long whatever it holds, so the size on disk cannot be used to judge one.
const MAX_ATTRIBUTE_BYTES: u64 = 4096;

fn read_trimmed(dir: &Path, file: &str) -> Option<String> {
    let mut bytes = Vec::new();
    fs::File::open(dir.join(file))
        .ok()?
        .take(MAX_ATTRIBUTE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    Some(text.trim().to_string())
}

fn read_hex(dir: &Path, file: &str) -> Option<u16> {
    u16::from_str_radix(&read_trimmed(dir, file)?, 16).ok()
}
