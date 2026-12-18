//! Lists the serial and USB printer ports the operating system currently reports.
//!
//! The first thing to run when a printer will not connect: it answers whether the device is
//! visible at all, and under what name, which is usually the whole problem.

use super::pad_right;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;
use crate::util::text::{is_blank, safe};

pub(crate) struct Scan;

/// Width of the description column.
const DESCRIPTION_WIDTH: usize = 28;

/// Width of the serial number column. A longer serial pushes the kind to the right instead of
/// being cut, because it is worth reading whole.
const SERIAL_WIDTH: usize = 16;

/// `value` cut to `width` UTF-16 code units, the last of them an ellipsis when anything was cut.
/// An empty value shows as a dash.
fn truncate(value: &str, width: usize) -> String {
    if value.is_empty() {
        return "-".to_string();
    }
    if value.encode_utf16().count() <= width {
        return value.to_string();
    }
    let mut kept = String::new();
    let mut units = 0;
    for ch in value.chars() {
        units += ch.len_utf16();
        if units > width - 1 {
            break;
        }
        kept.push(ch);
    }
    kept.push('…');
    kept
}

impl Command for Scan {
    fn name(&self) -> &str {
        "scan"
    }

    fn description(&self) -> &str {
        "List serial and USB printer ports visible to the system"
    }

    fn run(&self, _args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let ports = agent.ports().list();
        if ports.is_empty() {
            out.println("No printer ports found.");
            return Ok(());
        }

        out.println(&format!(
            "{} {} {} {} KIND",
            pad_right("PORT", 12),
            pad_right("DESCRIPTION", DESCRIPTION_WIDTH),
            pad_right("VID:PID", 10),
            pad_right("SERIAL", SERIAL_WIDTH)
        ));
        for port in ports {
            let serial = port
                .serial_number
                .as_deref()
                .map(safe)
                .filter(|serial| !is_blank(serial))
                .unwrap_or_else(|| "-".to_string());
            out.println(&format!(
                "{} {} {:04X}:{:04X} {} {}",
                pad_right(&safe(&port.name), 12),
                pad_right(
                    &truncate(&safe(&port.description), DESCRIPTION_WIDTH),
                    DESCRIPTION_WIDTH
                ),
                port.vendor_id,
                port.product_id,
                pad_right(&serial, SERIAL_WIDTH),
                port.connection.label()
            ));
        }
        Ok(())
    }
}
