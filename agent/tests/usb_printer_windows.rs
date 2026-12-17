#![cfg(windows)]
//! The Windows USB printer path: the overlapped write against a file and a pipe nobody reads, and
//! the listing and presence checks on whatever the host has attached.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::{Duration, Instant};

use fenpos_agent::device::settings::SerialSettings;
use fenpos_agent::enums::{Connection, FlowControl, Parity};
use fenpos_agent::serial::system::{OpenError, PortInfo, PortProvider, SystemPorts};
use fenpos_agent::serial::usb_windows::{
    Hive, com_port_present, list_usb_printers, open_overlapped, open_usb_printer,
    registry_string_present, usb_printer_present,
};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_INBOUND;
use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_TYPE_BYTE};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegDeleteKeyW, RegSetValueExW,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[test]
fn an_overlapped_write_to_a_file_lands_every_byte() {
    let path = std::env::temp_dir().join(format!("fenpos-usb-file-{}.bin", std::process::id()));
    std::fs::write(&path, b"").unwrap();
    let expected: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();

    let mut port = open_overlapped(path.to_str().unwrap(), Duration::from_secs(1)).unwrap();
    let mut sent = 0;
    while sent < expected.len() {
        let end = (sent + 1500).min(expected.len());
        let count = port.write(&expected[sent..end]).unwrap();
        assert!(count > 0);
        sent += count;
    }
    drop(port);

    let written = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(written, expected);
}

#[test]
fn a_write_nobody_reads_times_out() {
    let name = format!(r"\\.\pipe\fenpos-usb-test-{}", std::process::id());
    let wide_name = wide(&name);
    // SAFETY: `wide_name` is a nul-terminated UTF-16 string that outlives the call, and the
    // security attributes pointer may be null.
    let raw = unsafe {
        CreateNamedPipeW(
            wide_name.as_ptr(),
            PIPE_ACCESS_INBOUND,
            PIPE_TYPE_BYTE,
            1,
            1,
            1,
            0,
            std::ptr::null(),
        )
    };
    assert_ne!(raw, INVALID_HANDLE_VALUE);
    // SAFETY: `raw` is a pipe handle this test just created and nothing else owns.
    let server = unsafe { OwnedHandle::from_raw_handle(raw) };
    assert!(!server.as_raw_handle().is_null());

    let mut port = open_overlapped(&name, Duration::from_millis(200)).unwrap();
    let started = Instant::now();
    let outcome = port.write(&vec![0x55; 65_536]);
    assert!(started.elapsed() < Duration::from_secs(2));
    match outcome {
        Ok(count) => assert!(count < 65_536),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::TimedOut),
    }
}

#[test]
fn opening_a_path_that_does_not_exist_fails() {
    let missing = format!(r"\\.\pipe\fenpos-usb-missing-{}", std::process::id());
    assert!(open_overlapped(&missing, Duration::from_millis(200)).is_err());
}

fn odd_serial_settings() -> SerialSettings {
    SerialSettings {
        port: "USB-FFFF-FFFF-NOPE".to_string(),
        connection: Connection::UsbPrinter,
        baud_rate: 7,
        data_bits: 3,
        stop_bits: 9,
        parity: Parity::Mark,
        flow_control: FlowControl::XonxoffOut,
        auto_connect: false,
        auto_reconnect: false,
        reconnect_delay_seconds: 1,
        write_timeout_ms: 1000,
    }
}

#[test]
fn opening_a_printer_that_is_not_listed_is_not_found() {
    let outcome = open_usb_printer("USB-FFFF-FFFF-NOPE", Duration::from_secs(1));
    assert!(matches!(outcome, Err(OpenError::NotFound)));
}

#[test]
fn a_name_that_is_an_existing_path_is_never_opened() {
    let name = format!(r"\\.\pipe\fenpos-usb-guard-{}", std::process::id());
    let wide_name = wide(&name);
    // SAFETY: `wide_name` is a nul-terminated UTF-16 string that outlives the call, and the
    // security attributes pointer may be null.
    let raw = unsafe {
        CreateNamedPipeW(
            wide_name.as_ptr(),
            PIPE_ACCESS_INBOUND,
            PIPE_TYPE_BYTE,
            1,
            1,
            1,
            0,
            std::ptr::null(),
        )
    };
    assert_ne!(raw, INVALID_HANDLE_VALUE);
    // SAFETY: `raw` is a pipe handle this test just created and nothing else owns.
    let _server = unsafe { OwnedHandle::from_raw_handle(raw) };

    // The path exists and can be opened, so only the listing check keeps it from being opened.
    assert!(open_overlapped(&name, Duration::from_secs(1)).is_ok());
    let outcome = open_usb_printer(&name, Duration::from_secs(1));
    assert!(matches!(outcome, Err(OpenError::NotFound)));
}

#[test]
fn the_system_provider_opens_a_usb_printer_without_looking_at_serial_settings() {
    let port = PortInfo {
        name: "USB-FFFF-FFFF-NOPE".to_string(),
        description: String::new(),
        vendor_id: 0xFFFF,
        product_id: 0xFFFF,
        serial_number: None,
        connection: Connection::UsbPrinter,
    };
    let outcome = SystemPorts::new().open(&port, &odd_serial_settings());
    assert!(matches!(outcome, Err(OpenError::NotFound)));
}

/// Every COM port the serial crate lists must be seen by the registry check, which pins the key
/// it reads. A host with no COM ports passes without checking anything.
#[test]
fn every_listed_com_port_is_present() {
    for port in serialport::available_ports().unwrap_or_default() {
        if port.port_name.starts_with("COM") {
            assert!(com_port_present(&port.port_name), "{}", port.port_name);
        }
    }
}

#[test]
fn listing_without_a_usb_printer_does_not_fail() {
    for port in list_usb_printers() {
        assert_eq!(port.connection, Connection::UsbPrinter);
        assert!(port.name.starts_with("USB-"), "{}", port.name);
        assert!(!port.name.contains(['/', '\\']));
    }
}

#[test]
fn an_unknown_usb_printer_is_not_present() {
    assert!(!usb_printer_present("USB-FFFF-FFFF-NOPE"));
}

#[test]
fn an_unknown_com_port_is_not_present() {
    assert!(!com_port_present("COM250"));
}

/// A scratch registry key under the current user, deleted when dropped.
struct ScratchKey {
    path: Vec<u16>,
    key: HKEY,
}

impl ScratchKey {
    fn subkey(tag: &str) -> String {
        format!(r"Software\fenpos-agent-test-{}-{tag}", std::process::id())
    }

    fn create(tag: &str, values: &[(&str, &str, u32)]) -> ScratchKey {
        let path = wide(&ScratchKey::subkey(tag));
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `path` is nul-terminated and outlives the call, and `key` is writable. The
        // class, security attributes and disposition arguments may be null.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_WRITE,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(status, 0);
        let scratch = ScratchKey { path, key };
        for (name, text, kind) in values {
            let name = wide(name);
            let data: Vec<u16> = wide(text);
            // SAFETY: the key is open for writing, the name is nul-terminated, and the data
            // slice is readable for its byte length.
            let status = unsafe {
                RegSetValueExW(
                    scratch.key,
                    name.as_ptr(),
                    0,
                    *kind,
                    data.as_ptr().cast::<u8>(),
                    (data.len() * 2) as u32,
                )
            };
            assert_eq!(status, 0);
        }
        scratch
    }
}

impl Drop for ScratchKey {
    fn drop(&mut self) {
        // SAFETY: the key was opened by `create` and is closed once, then its name is deleted.
        unsafe {
            RegCloseKey(self.key);
            RegDeleteKeyW(HKEY_CURRENT_USER, self.path.as_ptr());
        }
    }
}

#[test]
fn a_registered_com_port_is_present_ignoring_case() {
    let _key = ScratchKey::create("sz", &[("\\Device\\Serial0", "COM77", REG_SZ)]);
    let subkey = ScratchKey::subkey("sz");
    assert!(registry_string_present(Hive::CurrentUser, &subkey, "COM77"));
    assert!(registry_string_present(Hive::CurrentUser, &subkey, "com77"));
    assert!(!registry_string_present(Hive::CurrentUser, &subkey, "COM7"));
}

#[test]
fn a_value_that_is_not_a_string_never_matches() {
    let _key = ScratchKey::create("expand", &[("COM78", "COM78", REG_EXPAND_SZ)]);
    let subkey = ScratchKey::subkey("expand");
    assert!(!registry_string_present(
        Hive::CurrentUser,
        &subkey,
        "COM78"
    ));
}

#[test]
fn a_missing_registry_key_has_no_ports() {
    assert!(!registry_string_present(
        Hive::CurrentUser,
        r"Software\fenpos-agent-test-does-not-exist",
        "COM1"
    ));
}
