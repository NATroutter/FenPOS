//! USB printer-class devices on Linux: finding them in sysfs and writing to their device nodes.
//!
//! Everything runs against a fixture tree and temp files. The real `/sys` and `/dev` are never
//! touched.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fenpos_agent::serial::sysfs::{UsbIdentity, usb_identity_in, usb_printers};
use fenpos_agent::serial::system::OpenError;
use fenpos_agent::serial::usb_linux::open_lp;

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fenpos-usblp-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, file: &str, value: &str) {
    fs::write(dir.join(file), format!("{value}\n")).unwrap();
}

fn class_entry(root: &Path, name: &str) {
    fs::create_dir_all(root.join("class/usbmisc").join(name)).unwrap();
}

fn node(dev: &Path, name: &str) {
    fs::create_dir_all(dev.join("usb")).unwrap();
    fs::write(dev.join("usb").join(name), b"").unwrap();
}

#[test]
fn lists_usblp_printers_that_have_a_device_node() {
    let root = temp_root("list");
    let sys = root.join("sys");
    let dev = root.join("dev");
    class_entry(&sys, "lp0");
    class_entry(&sys, "lp1");
    class_entry(&sys, "hiddev0");
    node(&dev, "lp0");
    node(&dev, "hiddev0");

    assert_eq!(usb_printers(&sys, &dev), vec!["usb/lp0".to_string()]);
}

#[test]
fn lists_nothing_when_the_usbmisc_class_is_missing() {
    let root = temp_root("none");

    assert_eq!(
        usb_printers(&root.join("sys"), &root.join("dev")),
        Vec::<String>::new()
    );
}

#[test]
fn lists_printers_sorted() {
    let root = temp_root("sorted");
    let sys = root.join("sys");
    let dev = root.join("dev");
    for name in ["lp2", "lp0", "lp1"] {
        class_entry(&sys, name);
        node(&dev, name);
    }

    assert_eq!(
        usb_printers(&sys, &dev),
        ["usb/lp0", "usb/lp1", "usb/lp2"].map(String::from).to_vec()
    );
}

#[test]
fn reads_a_usblp_printers_identity_from_its_usb_device() {
    let root = temp_root("identity");
    let usb_device = root.join("devices/pci0000:00/0000:00:14.0/usb1/1-1");
    let interface = usb_device.join("1-1:1.0");
    fs::create_dir_all(&interface).unwrap();
    write(&usb_device, "idVendor", "0416");
    write(&usb_device, "idProduct", "5011");
    write(&usb_device, "serial", "ABC123");
    write(&usb_device, "product", "POS58 Printer");
    let class = root.join("class/usbmisc/lp0");
    fs::create_dir_all(&class).unwrap();
    symlink(&interface, class.join("device")).unwrap();

    assert_eq!(
        usb_identity_in(&root, "usbmisc", "lp0"),
        Some(UsbIdentity {
            vendor_id: 0x0416,
            product_id: 0x5011,
            serial: Some("ABC123".to_string()),
            description: "POS58 Printer".to_string(),
        })
    );
}

#[test]
fn a_write_to_a_usb_printer_lands_every_byte() {
    let root = temp_root("write");
    let node = root.join("lp0");
    fs::write(&node, b"").unwrap();
    let mut port = open_lp(&node, Duration::from_secs(1)).unwrap();

    let payload: Vec<u8> = (0..10_000u32).map(|n| (n % 251) as u8).collect();
    let mut sent = 0;
    while sent < payload.len() {
        sent += port.write(&payload[sent..]).unwrap();
    }

    assert_eq!(fs::read(&node).unwrap(), payload);
}

#[test]
fn a_usb_printer_that_stops_taking_data_times_out() {
    use nix::fcntl::{OFlag, open};
    use nix::sys::stat::Mode;
    use nix::unistd::mkfifo;

    let root = temp_root("stall");
    let fifo = root.join("lp0");
    mkfifo(&fifo, Mode::from_bits_truncate(0o600)).unwrap();
    // A reader that never reads, so the pipe fills and every further write would block.
    let _reader = open(&fifo, OFlag::O_RDONLY | OFlag::O_NONBLOCK, Mode::empty()).unwrap();
    let mut port = open_lp(&fifo, Duration::from_millis(200)).unwrap();

    let started = Instant::now();
    let accepted = port.write(&vec![0u8; 1 << 20]).unwrap();

    assert!(accepted < 1 << 20);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_usb_printer_gets_no_serial_notice_for_leftover_flow_control() {
    use fenpos_agent::device::settings::SerialSettings;
    use fenpos_agent::enums::{Connection, FlowControl, Parity};
    use fenpos_agent::serial::system::notice;

    let mut settings = SerialSettings {
        port: "usb/lp0".to_string(),
        connection: Connection::Serial,
        baud_rate: 9600,
        data_bits: 8,
        stop_bits: 1,
        parity: Parity::None,
        flow_control: FlowControl::Dtr,
        auto_connect: false,
        auto_reconnect: false,
        reconnect_delay_seconds: 1,
        write_timeout_ms: 1000,
    };
    assert!(notice(&settings).is_some());

    settings.connection = Connection::UsbPrinter;
    assert_eq!(notice(&settings), None);
}

#[test]
fn opening_a_missing_node_is_not_found() {
    let root = temp_root("missing");

    let error = open_lp(&root.join("lp0"), Duration::from_secs(1))
        .err()
        .unwrap();

    assert_eq!(error, OpenError::NotFound);
}
