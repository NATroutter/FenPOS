//! Names and listing entries for USB printer-class devices on Windows.
//!
//! Windows identifies a printer interface by a long device path, which is no use as a name in a
//! config or a scan. The path does carry the vendor id, product id and either the device's serial
//! number or an instance id Windows made up, and the name is built from those. Everything here is
//! pure string work so it is tested on every platform, and the Windows module only feeds it the
//! paths the system reports.

use std::collections::HashSet;

use crate::enums::Connection;

use super::system::PortInfo;

/// The longest serial or instance text that goes into a name.
const MAX_SUFFIX: usize = 64;

/// What a USB printer interface path says about the device behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbPrintId {
    pub vendor_id: u16,
    pub product_id: u16,
    /// The device's own serial number. `None` when it has none, which is when the path holds an
    /// instance id Windows generated in its place.
    pub serial: Option<String>,
    /// The instance id Windows generated for a device with no serial. It comes from the hub and
    /// port the device sits in, so it is the same after a replug into that port and different for a
    /// second identical printer on another port. Only set when `serial` is `None`.
    pub instance: Option<String>,
}

/// One printer interface as the system listing reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbInterface {
    /// The interface path that `CreateFile` opens.
    pub path: String,
    /// The friendly name or device description, empty when the system has none.
    pub description: String,
}

/// A printer found in a listing, with the path that opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbPrinterEntry {
    pub path: String,
    pub port: PortInfo,
}

fn hex_id(segment: &str, prefix: &str) -> Option<u16> {
    let lower = segment.to_ascii_lowercase();
    let digits = lower.strip_prefix(prefix)?;
    if digits.len() != 4 {
        return None;
    }
    u16::from_str_radix(digits, 16).ok()
}

/// Reads the ids out of a USB printer interface path, in any letter case.
///
/// The path is split on `#`. The segment with `vid_XXXX` and `pid_XXXX` joined by `&` names the
/// device, and the segment after it is the serial number unless it is empty, is the interface
/// class guid, or holds an `&`, which marks an instance id Windows generated. Anything that does
/// not fit is not a USB printer and gives `None`.
pub fn parse_usbprint_path(path: &str) -> Option<UsbPrintId> {
    let segments: Vec<&str> = path.split('#').collect();
    for (index, segment) in segments.iter().enumerate() {
        let mut vendor = None;
        let mut product = None;
        for part in segment.split('&') {
            vendor = vendor.or_else(|| hex_id(part, "vid_"));
            product = product.or_else(|| hex_id(part, "pid_"));
        }
        let (Some(vendor_id), Some(product_id)) = (vendor, product) else {
            continue;
        };
        let next = segments
            .get(index + 1)
            .copied()
            .filter(|text| !text.is_empty() && !text.starts_with('{'));
        let (serial, instance) = match next {
            Some(text) if !text.contains('&') => (Some(text.to_string()), None),
            Some(text) => (None, Some(text.to_ascii_lowercase())),
            None => (None, None),
        };
        return Some(UsbPrintId {
            vendor_id,
            product_id,
            serial,
            instance,
        });
    }
    None
}

/// Keeps only the characters that are safe in a port name: ASCII letters and digits, `-` and `_`.
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c == '&' { '-' } else { c })
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(MAX_SUFFIX)
        .collect()
}

/// 32-bit FNV-1a. It is fixed by definition, so a name built from it is the same on every run and
/// every platform, which `std`'s randomised hashers are not.
fn fnv1a(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

/// The port name for a printer: `USB-VVVV-PPPP` followed by `-serial` when the device has one.
///
/// A device with no serial gets its instance id instead, so two identical printers on different
/// ports still have different names and a printer keeps its name across replugs into the same
/// port. Whatever is unsafe is dropped, so the name never holds a path separator, and a serial
/// that lost characters that way, or was cut to length, gets an eight digit hash of the original
/// after the readable part. Printers that still end up with the same name are told apart by
/// [`disambiguate`].
pub fn usb_printer_name(id: &UsbPrintId) -> String {
    let mut name = format!("USB-{:04X}-{:04X}", id.vendor_id, id.product_id);
    let suffix = match &id.serial {
        Some(serial) => {
            let cleaned = clean(serial);
            if cleaned == *serial {
                cleaned
            } else {
                // Cleaning lost characters or cut the serial, so two different serials could now
                // read the same. A hash of the raw serial keeps their names apart without
                // depending on the order the system lists them in.
                let hash = format!("{:08x}", fnv1a(serial));
                if cleaned.is_empty() {
                    hash
                } else {
                    format!("{cleaned}-{hash}")
                }
            }
        }
        None => id.instance.as_deref().map(clean).unwrap_or_default(),
    };
    if !suffix.is_empty() {
        name.push('-');
        name.push_str(&suffix);
    }
    name
}

/// Numbers repeated names: the second and later copies of a name get `-2`, `-3` and so on, in
/// order. A number that would collide with a name already in the list is skipped.
pub fn disambiguate(names: &mut [String]) {
    let mut taken: HashSet<String> = HashSet::new();
    let originals: HashSet<String> = names.iter().cloned().collect();
    for name in names.iter_mut() {
        if taken.insert(name.clone()) {
            continue;
        }
        let base = name.clone();
        let mut count = 2;
        loop {
            let candidate = format!("{base}-{count}");
            if !originals.contains(&candidate) && taken.insert(candidate.clone()) {
                *name = candidate;
                break;
            }
            count += 1;
        }
    }
}

/// Turns a system listing into printers. An interface whose path does not parse is skipped, the
/// rest keep the listing's order, and repeated names are numbered.
pub fn entries_from_interfaces(interfaces: &[UsbInterface]) -> Vec<UsbPrinterEntry> {
    let parsed: Vec<(&UsbInterface, UsbPrintId)> = interfaces
        .iter()
        .filter_map(|interface| Some((interface, parse_usbprint_path(&interface.path)?)))
        .collect();
    let mut names: Vec<String> = parsed.iter().map(|(_, id)| usb_printer_name(id)).collect();
    disambiguate(&mut names);
    parsed
        .into_iter()
        .zip(names)
        .map(|((interface, id), name)| UsbPrinterEntry {
            path: interface.path.clone(),
            port: PortInfo {
                name,
                description: interface.description.clone(),
                vendor_id: i32::from(id.vendor_id),
                product_id: i32::from(id.product_id),
                serial_number: id.serial,
                connection: Connection::UsbPrinter,
            },
        })
        .collect()
}
