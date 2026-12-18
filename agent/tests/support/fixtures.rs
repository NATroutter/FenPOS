use std::path::Path;

use fenpos_agent::device::settings::{Device, LimitSettings, PrintSettings, SerialSettings};
use fenpos_agent::enums::{Codepage, Connection, FlowControl, Parity};
use serde_json::Value;

/// Reads a golden fixture file from `tests/fixtures`.
pub fn load(name: &str) -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let parsed: Value = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{} is not JSON: {error}", path.display()));
    parsed
        .as_array()
        .unwrap_or_else(|| panic!("{} is not an array", path.display()))
        .clone()
}

/// Decodes the lowercase hex the fixture generator wrote.
pub fn hex_decode(hex: &str) -> Vec<u8> {
    assert!(hex.len().is_multiple_of(2), "odd-length hex string");
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex digit pair"))
        .collect()
}

/// Encodes bytes as lowercase hex, for failure messages.
pub fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Describes where two payloads part ways, or `None` when they are equal.
pub fn difference(expected: &[u8], actual: &[u8]) -> Option<String> {
    if expected == actual {
        return None;
    }
    let offset = expected
        .iter()
        .zip(actual)
        .position(|(a, b)| a != b)
        .unwrap_or(expected.len().min(actual.len()));
    let window =
        |bytes: &[u8]| hex_encode(&bytes[offset.min(bytes.len())..(offset + 8).min(bytes.len())]);
    Some(format!(
        "first difference at byte {offset} (expected {} bytes, got {}): expected {}.., got {}..",
        expected.len(),
        actual.len(),
        window(expected),
        window(actual)
    ))
}

/// The device the fixture generator built: what a `config.sync` with these values leaves behind.
///
/// Serial settings are fixed, the queue depth is ten, and the print settings follow the local
/// policy every device built from the wire gets.
pub fn device(name: &str, columns: u16, codepage: Codepage) -> Device {
    Device {
        name: name.to_string(),
        serial: SerialSettings {
            port: "COM3".to_string(),
            connection: Connection::Serial,
            baud_rate: 19200,
            data_bits: 8,
            stop_bits: 1,
            parity: Parity::None,
            flow_control: FlowControl::None,
            auto_connect: false,
            auto_reconnect: false,
            reconnect_delay_seconds: 5,
            write_timeout_ms: 5000,
        },
        print: PrintSettings::local(columns, codepage).expect("fixture columns are at least 1"),
        limits: LimitSettings::DEFAULTS.with_max_queue_depth(10),
        paused: false,
    }
}

/// Reads a codepage name as the fixtures spell it.
pub fn codepage(name: &str) -> Codepage {
    Codepage::parse_wire(name).unwrap_or_else(|| panic!("unknown codepage {name}"))
}

/// The serial settings the unit tests give every device.
pub fn unit_serial() -> SerialSettings {
    SerialSettings {
        port: "COM3".to_string(),
        connection: Connection::Serial,
        baud_rate: 9600,
        data_bits: 8,
        stop_bits: 1,
        parity: Parity::None,
        flow_control: FlowControl::None,
        auto_connect: true,
        auto_reconnect: true,
        reconnect_delay_seconds: 5,
        write_timeout_ms: 5000,
    }
}
