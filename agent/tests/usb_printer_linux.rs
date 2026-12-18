//! USB printer-class devices on Linux: finding them in sysfs and writing to their device nodes.
//!
//! Everything runs against a fixture tree and temp files. The real `/sys` and `/dev` are never
//! touched.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fenpos_agent::enums::Connection;
use fenpos_agent::serial::bounded::{OutputQueue, write_within};
use fenpos_agent::serial::platform_linux::FdQueue;
use fenpos_agent::serial::sysfs::{UsbIdentity, node_present, usb_identity_in, usb_printers};
use fenpos_agent::serial::system::OpenError;
use fenpos_agent::serial::usb_linux::{lp_open_failure, open_lp};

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

/// A sysfs tree that holds the printer `lp0`, the way a mounted `/sys` does while it is plugged in.
fn attached_sys(root: &Path) -> PathBuf {
    let sys = root.join("sys");
    fs::create_dir_all(sys.join("class/tty/ttyS0")).unwrap();
    class_entry(&sys, "lp0");
    sys
}

#[test]
fn a_write_to_a_usb_printer_lands_every_byte() {
    let root = temp_root("write");
    let sys = attached_sys(&root);
    let node = root.join("lp0");
    fs::write(&node, b"").unwrap();
    let mut port = open_lp(&node, &sys, Duration::from_secs(1)).unwrap();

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
    let sys = attached_sys(&root);
    let mut port = open_lp(&fifo, &sys, Duration::from_millis(200)).unwrap();

    let started = Instant::now();
    let accepted = port.write(&vec![0u8; 1 << 20]).unwrap();

    assert!(accepted < 1 << 20);
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// A pipe whose reader has not read, filled so that it takes one more byte and then reports itself
/// unwritable, the way a printer driver does while its last transfer is still in flight.
fn full_pipe(tag: &str) -> (OwnedFd, OwnedFd) {
    use nix::fcntl::{OFlag, open};
    use nix::sys::stat::Mode;
    use nix::unistd::{mkfifo, write as fd_write};

    let fifo = temp_root(tag).join("lp0");
    mkfifo(&fifo, Mode::from_bits_truncate(0o600)).unwrap();
    let reader = open(&fifo, OFlag::O_RDONLY | OFlag::O_NONBLOCK, Mode::empty()).unwrap();
    let writer = open(&fifo, OFlag::O_WRONLY | OFlag::O_NONBLOCK, Mode::empty()).unwrap();
    // Chunks too big to merge into the previous page take a page each, leaving one byte of room
    // in the last page once every slot is in use.
    let chunk = [0u8; 4095];
    while fd_write(&writer, &chunk).is_ok() {}
    (reader, writer)
}

fn drain(reader: &OwnedFd) {
    let mut sink = [0u8; 8192];
    while nix::unistd::read(reader, &mut sink).is_ok_and(|n| n > 0) {}
}

#[test]
fn a_chunk_the_device_has_taken_but_not_finished_is_not_yet_written() {
    let (reader, writer) = full_pipe("inflight");
    let mut queue = FdQueue::without_queue(writer.as_fd());
    assert_eq!(queue.queued().unwrap(), 1);

    let drainer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drain(&reader);
        reader
    });
    let started = Instant::now();
    let sent = write_within(&mut queue, &[7u8], Duration::from_secs(5)).unwrap();

    assert_eq!(sent, 1);
    assert!(started.elapsed() >= Duration::from_millis(250));
    drainer.join().unwrap();
}

/// A printer-class driver reports a transfer the disconnect killed as complete, so the
/// descriptor reads writable. The hang-up beside it is what tells the two apart.
#[test]
fn a_writable_descriptor_that_has_hung_up_is_an_error() {
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;

    let (ours, _theirs) = UnixStream::pair().unwrap();
    ours.shutdown(Shutdown::Both).unwrap();
    let mut fds = [nix::poll::PollFd::new(
        ours.as_fd(),
        nix::poll::PollFlags::POLLOUT,
    )];
    nix::poll::poll(&mut fds, nix::poll::PollTimeout::ZERO).unwrap();
    let events = fds[0].revents().unwrap();
    assert!(events.contains(nix::poll::PollFlags::POLLOUT | nix::poll::PollFlags::POLLHUP));

    let mut queue = FdQueue::without_queue(ours.as_fd());

    assert!(queue.queued().is_err());
}

#[test]
fn a_full_write_to_a_printer_whose_sysfs_entry_vanished_fails() {
    let root = temp_root("vanished");
    let sys = attached_sys(&root);
    let node = root.join("lp0");
    fs::write(&node, b"").unwrap();
    let mut port = open_lp(&node, &sys, Duration::from_secs(1)).unwrap();
    assert_eq!(port.write(b"ok").unwrap(), 2);

    fs::remove_dir_all(sys.join("class/usbmisc/lp0")).unwrap();
    let error = port.write(b"lost").unwrap_err();

    assert_eq!(error.raw_os_error(), Some(nix::libc::ENODEV));
}

#[test]
fn a_full_write_after_the_usbmisc_class_went_with_the_last_printer_fails() {
    let root = temp_root("noclass-write");
    let sys = attached_sys(&root);
    let node = root.join("lp0");
    fs::write(&node, b"").unwrap();
    let mut port = open_lp(&node, &sys, Duration::from_secs(1)).unwrap();

    fs::remove_dir_all(sys.join("class/usbmisc")).unwrap();

    assert!(port.write(b"lost").is_err());
}

#[test]
fn without_sysfs_a_full_write_succeeds() {
    let root = temp_root("nosys-write");
    let node = root.join("lp0");
    fs::write(&node, b"").unwrap();
    let mut port = open_lp(&node, &root.join("sys"), Duration::from_secs(1)).unwrap();

    assert_eq!(port.write(b"ok").unwrap(), 2);
}

#[test]
fn a_device_that_never_finishes_the_last_chunk_times_out() {
    let (_reader, writer) = full_pipe("never");
    let mut queue = FdQueue::without_queue(writer.as_fd());

    let started = Instant::now();
    let sent = write_within(&mut queue, &[7u8], Duration::from_millis(200)).unwrap();

    assert_eq!(sent, 0);
    assert!(started.elapsed() >= Duration::from_millis(200));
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

fn tty_entry(root: &Path, name: &str) {
    fs::create_dir_all(root.join("class/tty").join(name)).unwrap();
}

fn tty_node(dev: &Path, name: &str) {
    fs::create_dir_all(dev).unwrap();
    fs::write(dev.join(name), b"").unwrap();
}

#[test]
fn a_port_is_present_while_its_sysfs_entry_exists() {
    let root = temp_root("present");
    let sys = root.join("sys");
    let dev = root.join("dev");
    tty_entry(&sys, "ttyUSB0");
    tty_node(&dev, "ttyUSB0");
    class_entry(&sys, "lp0");
    node(&dev, "lp0");

    assert!(node_present(&sys, &dev, "ttyUSB0", Connection::Serial));
    assert!(node_present(&sys, &dev, "usb/lp0", Connection::UsbPrinter));
}

#[test]
fn a_port_whose_sysfs_entry_is_gone_is_absent_even_if_its_node_remains() {
    let root = temp_root("unplugged");
    let sys = root.join("sys");
    let dev = root.join("dev");
    tty_entry(&sys, "ttyUSB1");
    class_entry(&sys, "lp1");
    tty_node(&dev, "ttyUSB0");
    node(&dev, "lp0");

    assert!(!node_present(&sys, &dev, "ttyUSB0", Connection::Serial));
    assert!(!node_present(&sys, &dev, "usb/lp0", Connection::UsbPrinter));
}

#[test]
fn a_printer_is_absent_once_the_kernel_drops_the_usbmisc_class() {
    // Kernels before 6.6 create the usbmisc class on demand and destroy it when the last device
    // in it goes, so the class directory vanishes with the only printer. The tty class never goes.
    let root = temp_root("noclass");
    let sys = root.join("sys");
    let dev = root.join("dev");
    tty_entry(&sys, "ttyS0");
    node(&dev, "lp0");

    assert!(!node_present(&sys, &dev, "usb/lp0", Connection::UsbPrinter));
}

#[test]
fn a_port_with_no_node_is_absent_even_if_its_sysfs_entry_remains() {
    let root = temp_root("nonode");
    let sys = root.join("sys");
    let dev = root.join("dev");
    tty_entry(&sys, "ttyUSB0");
    class_entry(&sys, "lp0");
    fs::create_dir_all(&dev).unwrap();

    assert!(!node_present(&sys, &dev, "ttyUSB0", Connection::Serial));
    assert!(!node_present(&sys, &dev, "usb/lp0", Connection::UsbPrinter));
}

#[test]
fn without_sysfs_the_node_decides() {
    let root = temp_root("nosys");
    let sys = root.join("sys");
    let dev = root.join("dev");
    tty_node(&dev, "ttyUSB0");
    node(&dev, "lp0");

    assert!(node_present(&sys, &dev, "ttyUSB0", Connection::Serial));
    assert!(node_present(&sys, &dev, "usb/lp0", Connection::UsbPrinter));
    assert!(!node_present(&sys, &dev, "ttyUSB9", Connection::Serial));
    assert!(!node_present(&sys, &dev, "usb/lp9", Connection::UsbPrinter));
}

#[test]
fn a_name_of_the_wrong_shape_for_its_kind_is_absent() {
    let root = temp_root("shape");
    let sys = root.join("sys");
    let dev = root.join("dev");
    tty_node(&dev, "ttyUSB0");
    node(&dev, "lp0");

    assert!(!node_present(&sys, &dev, "usb/lp0", Connection::Serial));
    assert!(!node_present(&sys, &dev, "ttyUSB0", Connection::UsbPrinter));
    assert!(!node_present(
        &sys,
        &dev,
        "usb/hiddev0",
        Connection::UsbPrinter
    ));
    assert!(!node_present(&sys, &dev, "../ttyUSB0", Connection::Serial));
    assert!(!node_present(&sys, &dev, "", Connection::Serial));
}

#[test]
fn opening_a_missing_node_is_not_found() {
    let root = temp_root("missing");

    let error = open_lp(&root.join("lp0"), &root.join("sys"), Duration::from_secs(1))
        .err()
        .unwrap();

    assert_eq!(error, OpenError::NotFound);
}

/// A node the agent may not open is a permission problem, usually a missing `lp` group, and the
/// operator should read the system's reason rather than be told to look for another program.
#[test]
fn a_node_the_agent_may_not_open_fails_with_the_reason() {
    use nix::errno::Errno;

    for errno in [Errno::EACCES, Errno::EPERM] {
        match lp_open_failure(errno) {
            OpenError::Failed(reason) => assert_eq!(reason, errno.desc(), "{errno:?}"),
            other => panic!("{errno:?} gave {other:?}"),
        }
    }
}

/// ENODEV and ENXIO mean the device behind the node is gone, which is not another program holding
/// it. A node that exists but cannot be opened for any other reason is still reported as busy.
#[test]
fn a_node_whose_device_is_gone_is_not_found_rather_than_busy() {
    use nix::errno::Errno;

    assert_eq!(lp_open_failure(Errno::ENODEV), OpenError::NotFound);
    assert_eq!(lp_open_failure(Errno::ENXIO), OpenError::NotFound);
    assert_eq!(lp_open_failure(Errno::ENOENT), OpenError::NotFound);
    assert!(matches!(lp_open_failure(Errno::EBUSY), OpenError::Busy(_)));
}
