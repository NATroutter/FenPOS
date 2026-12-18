//! The serial layer follows the device set the server pushes.
//!
//! Most devices here have `auto_connect` off, so nothing is opened and what is pinned down is
//! which handlers survive a snapshot, the property that decides whether a reconnect interrupts
//! printing.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use fenpos_agent::device::settings::{Device, LimitSettings, PrintSettings};
use fenpos_agent::enums::{Codepage, ConnectionStatus};
use fenpos_agent::serial::handler::SerialHandler;
use fenpos_agent::serial::manager::DeviceConnectionManager;
use fenpos_agent::serial::system::{OpenError, PortProvider};

use fenpos_agent::serial::port::PrinterPort;
use support::fake_ports::{
    FakePorts, ReleaseOnDrop, WriteMode, eventually, recording_reporter, serial_settings, usb_port,
};

fn manager(ports: &Arc<FakePorts>) -> DeviceConnectionManager {
    let (reporter, _) = recording_reporter();
    let provider: Arc<dyn PortProvider> = ports.clone();
    DeviceConnectionManager::new(provider, reporter)
}

fn device(name: &str, port: &str) -> Device {
    let mut serial = serial_settings(port);
    serial.baud_rate = 19200;
    serial.reconnect_delay_seconds = 5;
    serial.write_timeout_ms = 5000;
    Device {
        name: name.to_string(),
        serial,
        print: PrintSettings::local(32, Codepage::Cp858).unwrap(),
        limits: LimitSettings::DEFAULTS.with_max_queue_depth(10),
        paused: false,
    }
}

#[test]
fn holds_no_handlers_until_the_server_pushes_devices() {
    let connections = manager(&FakePorts::new(vec![]));

    assert!(connections.device_names().is_empty());
    assert!(connections.handler("kitchen").is_none());
    assert!(connections.port("kitchen").is_none());
}

#[test]
fn creates_a_handler_for_each_device_in_the_snapshot() {
    let connections = manager(&FakePorts::new(vec![]));

    connections.apply_devices(&[device("bar", "COM1"), device("kitchen", "COM3")]);

    assert_eq!(connections.device_names(), vec!["bar", "kitchen"]);
    assert_eq!(
        connections.handler("kitchen").unwrap().settings().port,
        "COM3"
    );
    assert_eq!(
        connections.port("kitchen").unwrap().device_name(),
        "kitchen"
    );
    connections.shutdown();
}

#[test]
fn keeps_the_handler_when_the_snapshot_repeats_unchanged() {
    let connections = manager(&FakePorts::new(vec![]));
    connections.apply_devices(&[device("kitchen", "COM3")]);
    let first = connections.handler("kitchen").unwrap();

    connections.apply_devices(&[device("kitchen", "COM3")]);

    // The server sends a whole snapshot on every reconnect. Replacing the handler would close a
    // working port, so an unchanged device must come through untouched.
    assert!(Arc::ptr_eq(
        &first,
        &connections.handler("kitchen").unwrap()
    ));
    connections.shutdown();
}

#[test]
fn replaces_the_handler_when_serial_settings_change() {
    let connections = manager(&FakePorts::new(vec![]));
    connections.apply_devices(&[device("kitchen", "COM3")]);
    let first = connections.handler("kitchen").unwrap();

    connections.apply_devices(&[device("kitchen", "COM9")]);

    let replacement = connections.handler("kitchen").unwrap();
    assert!(!Arc::ptr_eq(&first, &replacement));
    assert_eq!(replacement.settings().port, "COM9");
    connections.shutdown();
}

#[test]
fn leaves_other_devices_alone_when_one_changes() {
    let connections = manager(&FakePorts::new(vec![]));
    connections.apply_devices(&[device("bar", "COM1"), device("kitchen", "COM3")]);
    let bar = connections.handler("bar").unwrap();

    connections.apply_devices(&[device("bar", "COM1"), device("kitchen", "COM9")]);

    assert!(Arc::ptr_eq(&bar, &connections.handler("bar").unwrap()));
    assert_eq!(connections.device_names(), vec!["bar", "kitchen"]);
    connections.shutdown();
}

#[test]
fn drops_handlers_for_devices_the_server_no_longer_lists() {
    let connections = manager(&FakePorts::new(vec![]));
    connections.apply_devices(&[device("bar", "COM1"), device("kitchen", "COM3")]);

    connections.apply_devices(&[device("kitchen", "COM3")]);

    assert!(connections.handler("bar").is_none());
    assert_eq!(connections.device_names(), vec!["kitchen"]);
    connections.shutdown();
}

#[test]
fn drops_every_handler_when_the_snapshot_is_empty() {
    let connections = manager(&FakePorts::new(vec![]));
    connections.apply_devices(&[device("kitchen", "COM3")]);

    connections.apply_devices(&[]);

    assert!(connections.device_names().is_empty());
}

#[test]
fn refuses_a_port_the_machine_does_not_report() {
    // The path arrives from the server. Opening whatever it names is how a config sync could
    // reach /dev/tty and write ESC/POS bytes to the operator's own terminal. The panel fills its
    // picker from a scan, so a legitimate configuration always names a listed port.
    let ports = FakePorts::new(vec![usb_port("ttyUSB0", None)]);
    let (reporter, _) = recording_reporter();
    let provider: Arc<dyn PortProvider> = ports.clone();
    let handler = SerialHandler::new(
        "kitchen".to_string(),
        serial_settings("/definitely/not/a/serial/port"),
        provider,
        reporter,
    );

    handler.connect();

    assert_eq!(
        fenpos_agent::serial::port::PrinterPort::status(handler.as_ref()),
        ConnectionStatus::NoDevice
    );
    assert_eq!(ports.open_count(), 0);
}

#[test]
fn an_auto_connect_device_opens_when_it_appears() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let connections = manager(&ports);
    let mut kitchen = device("kitchen", "COM3");
    kitchen.serial.auto_connect = true;

    connections.apply_devices(&[kitchen]);

    assert_eq!(connections.status("kitchen"), ConnectionStatus::Connected);
    assert_eq!(connections.status("bar"), ConnectionStatus::Disconnected);
    connections.shutdown();
    assert!(connections.device_names().is_empty());
}

#[test]
fn an_absent_auto_connect_device_starts_reconnecting() {
    let ports = FakePorts::new(vec![]);
    let connections = manager(&ports);
    let mut kitchen = device("kitchen", "COM3");
    kitchen.serial.auto_connect = true;
    kitchen.serial.auto_reconnect = true;

    connections.apply_devices(&[kitchen]);

    let handler = connections.handler("kitchen").unwrap();
    assert_eq!(connections.status("kitchen"), ConnectionStatus::NoDevice);
    assert!(handler.is_reconnecting());
    connections.shutdown();
    assert!(support::fake_ports::eventually(
        std::time::Duration::from_millis(1500),
        || !handler.is_reconnecting()
    ));
}

#[test]
fn an_unsupported_setting_does_not_start_reconnecting() {
    let ports = FakePorts::new(vec![usb_port("ttyUSB0", None)]);
    ports.fail_open(Some(OpenError::Unsupported(
        "MARK parity is not supported by this port's driver".to_string(),
    )));
    let (reporter, reported) = recording_reporter();
    let provider: Arc<dyn PortProvider> = ports.clone();
    let connections = DeviceConnectionManager::new(provider, reporter);
    let mut kitchen = device("kitchen", "ttyUSB0");
    kitchen.serial.auto_connect = true;
    kitchen.serial.auto_reconnect = true;

    connections.apply_devices(&[kitchen]);

    assert_eq!(
        connections.status("kitchen"),
        ConnectionStatus::FailedToConnect
    );
    assert!(!connections.handler("kitchen").unwrap().is_reconnecting());
    assert_eq!(reported.lock().unwrap().len(), 1);
    connections.shutdown();
}

const TICK: Duration = Duration::from_millis(50);

fn fast_manager(ports: &Arc<FakePorts>) -> DeviceConnectionManager {
    let (reporter, _) = recording_reporter();
    let provider: Arc<dyn PortProvider> = ports.clone();
    DeviceConnectionManager::with_presence_interval(provider, reporter, TICK)
}

fn auto_device(name: &str, port: &str) -> Device {
    let mut device = device(name, port);
    device.serial.auto_connect = true;
    device.serial.auto_reconnect = true;
    device
}

#[test]
fn an_idle_unplug_is_noticed_within_a_few_intervals() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let connections = fast_manager(&ports);
    connections.apply_devices(&[auto_device("kitchen", "COM3")]);
    let handler = connections.handler("kitchen").unwrap();
    assert_eq!(handler.status(), ConnectionStatus::Connected);

    ports.set_ports(vec![]);

    assert!(eventually(Duration::from_secs(2), || connections
        .status("kitchen")
        == ConnectionStatus::NoDevice));
    assert!(handler.is_reconnecting());
    connections.shutdown();
}

#[test]
fn the_checker_skips_a_handler_that_is_writing() {
    let ports = FakePorts::new(vec![usb_port("COM3", None), usb_port("COM4", None)]);
    let connections = fast_manager(&ports);
    connections.apply_devices(&[auto_device("kitchen", "COM3"), auto_device("bar", "COM4")]);
    ports.set_write_mode(WriteMode::Hold);
    let _release = ReleaseOnDrop(Arc::clone(&ports));
    let printer = connections.port("kitchen").unwrap();
    let writer = std::thread::spawn(move || printer.write(b"x"));
    assert!(ports.await_writes_started(1, Duration::from_secs(5)));
    ports.set_ports(vec![]);

    // The idle handler is noticed, so the checker is running and has been through the writing
    // one. Several more intervals then pass with the write still held, and the writing handler
    // must still be untouched.
    assert!(eventually(Duration::from_secs(2), || connections
        .status("bar")
        == ConnectionStatus::NoDevice));
    std::thread::sleep(TICK * 6);

    assert_eq!(connections.status("kitchen"), ConnectionStatus::Connected);
    ports.release_writes();
    writer.join().unwrap().unwrap();
    assert!(eventually(Duration::from_secs(2), || connections
        .status("kitchen")
        == ConnectionStatus::NoDevice));
    connections.shutdown();
}

#[test]
fn an_idle_unplug_reports_the_change_once() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let connections = fast_manager(&ports);
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&changes);
    connections.on_change(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    connections.apply_devices(&[auto_device("kitchen", "COM3")]);
    std::thread::sleep(TICK * 3);
    assert_eq!(changes.load(Ordering::SeqCst), 0);

    ports.set_ports(vec![]);

    assert!(eventually(Duration::from_secs(2), || changes
        .load(Ordering::SeqCst)
        > 0));
    std::thread::sleep(TICK * 6);
    assert_eq!(changes.load(Ordering::SeqCst), 1);
    assert_eq!(connections.status("kitchen"), ConnectionStatus::NoDevice);
    connections.shutdown();
}

#[test]
fn the_checker_checks_only_connected_handlers_and_lists_nothing_while_they_are_present() {
    let ports = FakePorts::new(vec![usb_port("COM1", None), usb_port("COM2", None)]);
    let connections = fast_manager(&ports);
    let mut idle = device("bar", "COM9");
    idle.serial.auto_connect = false;

    connections.apply_devices(&[auto_device("a", "COM1"), auto_device("b", "COM2"), idle]);
    let lists = ports.list_calls();
    let before = ports.present_calls();
    std::thread::sleep(TICK * 6);

    assert_eq!(ports.list_calls(), lists);
    assert_eq!(ports.present_calls_for("COM9"), 0);
    assert!(ports.present_calls_for("COM1") >= 4);
    assert!(ports.present_calls_for("COM2") >= 4);
    let asked = ports.present_calls() - before;
    // Two connected handlers per tick, at least four ticks in six intervals. No ceiling, because a
    // loaded machine may run extra ticks but never fewer than this many.
    assert!(asked >= 2 * 4, "present was asked {asked} times");
    connections.shutdown();
}

#[test]
fn shutdown_stops_the_presence_checker() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let connections = fast_manager(&ports);
    connections.apply_devices(&[auto_device("kitchen", "COM3")]);
    assert!(eventually(Duration::from_secs(2), || ports.present_calls() > 0));

    connections.shutdown();

    let after = ports.present_calls();
    std::thread::sleep(TICK * 4);
    assert_eq!(ports.present_calls(), after);
}

#[test]
fn the_default_interval_does_not_delay_shutdown() {
    let ports = FakePorts::new(vec![]);
    let connections = manager(&ports);
    let started = std::time::Instant::now();

    connections.shutdown();

    assert!(started.elapsed() < Duration::from_secs(1));
}

/// Linux has no DSR/DTR flow control. A printer configured for it still prints, without flow
/// control, and the operator is told so once each time the port is set up.
#[cfg(target_os = "linux")]
#[test]
fn a_dsr_or_dtr_device_opens_on_linux_and_says_so_once() {
    use fenpos_agent::enums::{FlowControl, LogLevel};

    const NOTICE: &str =
        "DSR/DTR flow control is not available on Linux, so this printer runs without flow control";
    for flow in [FlowControl::Dsr, FlowControl::Dtr] {
        let ports = FakePorts::new(vec![usb_port("ttyUSB0", None)]);
        let (reporter, reported) = recording_reporter();
        let provider: Arc<dyn PortProvider> = ports.clone();
        let connections = DeviceConnectionManager::new(provider, reporter);
        let mut kitchen = device("kitchen", "ttyUSB0");
        kitchen.serial.auto_connect = true;
        kitchen.serial.flow_control = flow;

        connections.apply_devices(std::slice::from_ref(&kitchen));
        connections.apply_devices(std::slice::from_ref(&kitchen));

        assert_eq!(
            connections.status("kitchen"),
            ConnectionStatus::Connected,
            "{flow:?}"
        );
        let reported = reported.lock().unwrap().clone();
        assert_eq!(reported.len(), 1, "{flow:?}: {reported:?}");
        assert_eq!(reported[0].level, LogLevel::Warn);
        assert_eq!(reported[0].device.as_deref(), Some("kitchen"));
        assert_eq!(reported[0].message, NOTICE);
        connections.shutdown();
    }
}
