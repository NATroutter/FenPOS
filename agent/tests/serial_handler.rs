//! The serial handler against scripted ports: which status each connection outcome leaves, how
//! write failures are told apart, and when the reconnect loop runs.

mod support;

use std::io;
use std::sync::Arc;
use std::time::Duration;

use fenpos_agent::enums::{Connection, ConnectionStatus, LogLevel};
use fenpos_agent::serial::handler::{Presence, SerialHandler};
use fenpos_agent::serial::port::PrinterPort;
use fenpos_agent::serial::system::{OpenError, PortProvider, port_matches};

use support::fake_ports::{
    FakePorts, ReleaseOnDrop, WriteMode, eventually, recording_reporter, serial_settings, usb_port,
    usb_printer_port,
};

const MARK_UNSUPPORTED: &str = "MARK parity is not supported by this port's driver";

fn handler(
    ports: &Arc<FakePorts>,
    settings: fenpos_agent::device::settings::SerialSettings,
) -> Arc<SerialHandler> {
    let (reporter, _) = recording_reporter();
    let provider: Arc<dyn PortProvider> = ports.clone();
    SerialHandler::new("kitchen".to_string(), settings, provider, reporter)
}

#[test]
fn a_port_the_system_does_not_list_is_never_opened() {
    let ports = FakePorts::new(vec![usb_port("ttyUSB1", Some("A1"))]);
    let handler = handler(&ports, serial_settings("ttyUSB0"));

    assert_eq!(handler.connect(), ConnectionStatus::NoDevice);

    assert_eq!(handler.status(), ConnectionStatus::NoDevice);
    assert_eq!(ports.open_count(), 0);
}

#[test]
fn a_busy_port_fails_to_connect() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    ports.fail_open(Some(OpenError::Busy("Access is denied.".to_string())));
    let handler = handler(&ports, serial_settings("COM3"));

    assert_eq!(handler.connect(), ConnectionStatus::FailedToConnect);
    assert_eq!(ports.opened(), vec!["COM3".to_string()]);
    assert_eq!(
        handler.last_failure().as_deref(),
        Some("Could not open COM3. Another program may be using it.")
    );
}

#[test]
fn a_port_that_vanished_before_opening_is_reported_missing() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    ports.fail_open(Some(OpenError::NotFound));
    let handler = handler(&ports, serial_settings("COM3"));

    assert_eq!(handler.connect(), ConnectionStatus::NoDevice);
}

#[test]
fn the_full_device_path_matches_the_listed_short_name() {
    let ports = FakePorts::new(vec![usb_port("ttyUSB0", Some("A1"))]);
    let handler = handler(&ports, serial_settings("/dev/ttyUSB0"));

    assert_eq!(handler.connect(), ConnectionStatus::Connected);
    // The listed name is what gets opened, never the configured string.
    assert_eq!(ports.opened(), vec!["ttyUSB0".to_string()]);
}

#[test]
fn port_names_match_exactly_or_by_device_path() {
    assert!(port_matches("ttyUSB0", "ttyUSB0"));
    assert!(port_matches("/dev/ttyUSB0", "ttyUSB0"));
    assert!(port_matches("COM3", "COM3"));
    // Compared case for case, as the system reports them.
    assert!(!port_matches("com3", "COM3"));
    assert!(!port_matches("/dev/../dev/ttyUSB0", "ttyUSB0"));
    assert!(!port_matches("/dev/tty", "ttyUSB0"));
    assert!(!port_matches("ttyUSB", "ttyUSB0"));
    assert!(!port_matches("", "ttyUSB0"));
}

#[test]
fn connecting_twice_opens_the_port_once() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));

    handler.connect();
    assert_eq!(handler.connect(), ConnectionStatus::Connected);
    assert_eq!(ports.open_count(), 1);
}

#[test]
fn a_connected_port_writes_the_whole_payload() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();

    let payload = vec![0x1Bu8; 9000];
    handler.write(&payload).unwrap();

    assert_eq!(ports.written(), payload);
}

#[test]
fn writing_to_a_closed_port_fails() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));

    let error = handler.write(b"x").unwrap_err();

    assert_eq!(error.message(), "[kitchen] Port is not open");
}

#[test]
fn a_write_that_stalls_part_way_is_a_short_write_and_keeps_the_connection() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();
    ports.set_write_mode(WriteMode::Budget(100));

    let error = handler.write(&[0u8; 300]).unwrap_err();

    assert_eq!(
        error.message(),
        "[kitchen] Wrote only 100 of 300 bytes before timing out"
    );
    assert_eq!(handler.status(), ConnectionStatus::Connected);
    assert!(!handler.is_reconnecting());
}

#[test]
fn a_write_that_times_out_after_a_full_chunk_keeps_the_connection() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();
    // The second chunk gets nothing through and the port reports a timeout error.
    ports.set_write_mode(WriteMode::Budget(4096));

    let error = handler.write(&[0u8; 5000]).unwrap_err();

    assert_eq!(
        error.message(),
        "[kitchen] Wrote only 4096 of 5000 bytes before timing out"
    );
    assert_eq!(handler.status(), ConnectionStatus::Connected);
}

#[test]
fn a_write_timeout_before_any_byte_keeps_the_connection() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();
    ports.set_write_mode(WriteMode::Fail(io::ErrorKind::TimedOut));

    let error = handler.write(&[0u8; 300]).unwrap_err();

    assert_eq!(
        error.message(),
        "[kitchen] Wrote only 0 of 300 bytes before timing out"
    );
    assert_eq!(handler.status(), ConnectionStatus::Connected);
}

#[test]
fn a_write_error_means_the_device_is_lost_and_starts_reconnecting() {
    let ports = FakePorts::new(vec![usb_port("COM3", Some("A1"))]);
    let mut settings = serial_settings("COM3");
    settings.auto_reconnect = true;
    let handler = handler(&ports, settings);
    handler.connect();
    ports.set_write_mode(WriteMode::Fail(io::ErrorKind::Other));

    let error = handler.write(&[0u8; 300]).unwrap_err();

    assert_eq!(error.message(), "[kitchen] Write failed");
    assert_eq!(handler.status(), ConnectionStatus::NoDevice);
    assert!(handler.is_reconnecting());
    // The port is closed, so the next write does not reach the device.
    assert_eq!(
        handler.write(b"x").unwrap_err().message(),
        "[kitchen] Port is not open"
    );
    handler.shutdown();
}

#[test]
fn a_lost_device_without_auto_reconnect_stays_lost() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();
    ports.set_write_mode(WriteMode::Fail(io::ErrorKind::BrokenPipe));

    handler.write(b"x").unwrap_err();

    assert_eq!(handler.status(), ConnectionStatus::NoDevice);
    assert!(!handler.is_reconnecting());
}

#[test]
fn the_reconnect_loop_comes_back_to_the_same_device() {
    let ports = FakePorts::new(vec![usb_port("COM3", Some("A1"))]);
    let mut settings = serial_settings("COM3");
    settings.auto_reconnect = true;
    let handler = handler(&ports, settings);
    handler.connect();
    ports.set_write_mode(WriteMode::Fail(io::ErrorKind::Other));
    handler.write(b"x").unwrap_err();
    ports.set_write_mode(WriteMode::Accept);

    assert!(eventually(Duration::from_secs(10), || handler.status()
        == ConnectionStatus::Connected));
    assert!(eventually(Duration::from_secs(1), || !handler.is_reconnecting()));
    assert_eq!(ports.open_count(), 2);
}

#[test]
fn the_reconnect_loop_refuses_a_port_whose_serial_number_changed() {
    let ports = FakePorts::new(vec![usb_port("COM3", Some("A1"))]);
    let mut settings = serial_settings("COM3");
    settings.auto_reconnect = true;
    let handler = handler(&ports, settings);
    handler.connect();
    ports.set_write_mode(WriteMode::Fail(io::ErrorKind::Other));
    handler.write(b"x").unwrap_err();

    // A different adapter now answers to the same name.
    ports.set_ports(vec![usb_port("COM3", Some("B2"))]);
    let listed = ports.list_calls();
    assert!(ports.await_list_calls(listed + 2, Duration::from_secs(5)));

    assert_eq!(handler.status(), ConnectionStatus::NoDevice);
    assert_eq!(ports.open_count(), 1);
    assert!(handler.is_reconnecting());

    // The original adapter returns, and only then does the loop reconnect.
    ports.set_ports(vec![usb_port("COM3", Some("A1"))]);
    assert!(eventually(Duration::from_secs(10), || handler.status()
        == ConnectionStatus::Connected));
    assert_eq!(ports.open_count(), 2);
}

#[test]
fn without_a_serial_number_the_vendor_and_product_must_match() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let mut settings = serial_settings("COM3");
    settings.auto_reconnect = true;
    let handler = handler(&ports, settings);
    handler.connect();
    ports.set_write_mode(WriteMode::Fail(io::ErrorKind::Other));
    handler.write(b"x").unwrap_err();

    let mut other = usb_port("COM3", None);
    other.product_id = 0x6015;
    ports.set_ports(vec![other]);
    let listed = ports.list_calls();
    assert!(ports.await_list_calls(listed + 2, Duration::from_secs(5)));

    assert_eq!(ports.open_count(), 1);
    handler.shutdown();
}

fn usb_printer_settings(port: &str) -> fenpos_agent::device::settings::SerialSettings {
    let mut settings = serial_settings(port);
    settings.connection = Connection::UsbPrinter;
    settings
}

/// Connects a handler whose configured kind and listed kind disagree, and checks that it is
/// refused before any open, tells the operator once, and never starts a reconnect loop.
fn assert_kind_mismatch_is_refused(
    listed: fenpos_agent::serial::system::PortInfo,
    mut settings: fenpos_agent::device::settings::SerialSettings,
    message: &str,
) {
    settings.auto_reconnect = true;
    let ports = FakePorts::new(vec![listed]);
    let (reporter, reported) = recording_reporter();
    let provider: Arc<dyn PortProvider> = ports.clone();
    let handler = SerialHandler::new("kitchen".to_string(), settings, provider, reporter);

    assert_eq!(handler.connect(), ConnectionStatus::FailedToConnect);
    handler.start_reconnect_loop();

    assert_eq!(ports.open_count(), 0);
    assert_eq!(handler.last_failure().as_deref(), Some(message));
    assert!(!handler.is_reconnecting());
    let reported = reported.lock().unwrap().clone();
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].level, LogLevel::Warn);
    assert_eq!(reported[0].device.as_deref(), Some("kitchen"));
    assert_eq!(reported[0].message, message);
}

#[test]
fn a_usb_printer_device_refuses_a_serial_port() {
    assert_kind_mismatch_is_refused(
        usb_port("ttyUSB0", Some("A1")),
        usb_printer_settings("ttyUSB0"),
        "ttyUSB0 is a serial port, but this device uses a USB printer connection. Change its connection type in the panel.",
    );
}

#[test]
fn a_serial_device_refuses_a_usb_printer_port() {
    assert_kind_mismatch_is_refused(
        usb_printer_port("usb/lp0", Some("A1")),
        serial_settings("usb/lp0"),
        "usb/lp0 is a USB printer port, but this device uses a serial connection. Change its connection type in the panel.",
    );
}

#[test]
fn a_usb_printer_device_opens_a_usb_printer_port() {
    let ports = FakePorts::new(vec![usb_printer_port("usb/lp0", Some("A1"))]);
    let handler = handler(&ports, usb_printer_settings("usb/lp0"));

    assert_eq!(handler.connect(), ConnectionStatus::Connected);

    assert_eq!(ports.opened(), vec!["usb/lp0".to_string()]);
}

#[test]
fn the_full_dev_path_of_a_usb_printer_matches() {
    let ports = FakePorts::new(vec![usb_printer_port("usb/lp0", Some("A1"))]);
    let handler = handler(&ports, usb_printer_settings("/dev/usb/lp0"));

    assert_eq!(handler.connect(), ConnectionStatus::Connected);

    assert_eq!(ports.opened(), vec!["usb/lp0".to_string()]);
}

#[test]
fn a_usb_printer_reconnects_only_to_the_same_printer() {
    let ports = FakePorts::new(vec![usb_printer_port("usb/lp0", Some("A1"))]);
    let mut settings = usb_printer_settings("usb/lp0");
    settings.auto_reconnect = true;
    let handler = handler(&ports, settings);
    handler.connect();
    ports.set_write_mode(WriteMode::Fail(io::ErrorKind::Other));
    handler.write(b"x").unwrap_err();

    ports.set_ports(vec![usb_printer_port("usb/lp0", Some("B2"))]);
    let listed = ports.list_calls();
    assert!(ports.await_list_calls(listed + 2, Duration::from_secs(5)));
    assert_eq!(handler.status(), ConnectionStatus::NoDevice);
    assert_eq!(ports.open_count(), 1);

    ports.set_ports(vec![usb_printer_port("usb/lp0", Some("A1"))]);
    ports.set_write_mode(WriteMode::Accept);
    assert!(eventually(Duration::from_secs(10), || handler.status()
        == ConnectionStatus::Connected));
    assert_eq!(ports.open_count(), 2);
}

#[test]
fn a_setting_the_platform_cannot_apply_fails_without_retrying() {
    let ports = FakePorts::new(vec![usb_port("ttyUSB0", Some("A1"))]);
    ports.fail_open(Some(OpenError::Unsupported(MARK_UNSUPPORTED.to_string())));
    let mut settings = serial_settings("ttyUSB0");
    settings.auto_reconnect = true;
    let (reporter, reported) = recording_reporter();
    let provider: Arc<dyn PortProvider> = ports.clone();
    let handler = SerialHandler::new("kitchen".to_string(), settings, provider, reporter);

    assert_eq!(handler.connect(), ConnectionStatus::FailedToConnect);
    handler.start_reconnect_loop();

    assert!(!handler.is_reconnecting());
    assert_eq!(handler.last_failure().as_deref(), Some(MARK_UNSUPPORTED));
    let reported = reported.lock().unwrap().clone();
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].level, LogLevel::Warn);
    assert_eq!(reported[0].device.as_deref(), Some("kitchen"));
    assert_eq!(reported[0].message, MARK_UNSUPPORTED);
}

/// A flow-control setting the driver quietly dropped is worth telling the operator about, but the
/// printer still works without it, so the port stays open.
#[test]
fn a_flow_control_setting_the_driver_dropped_is_reported_and_the_port_connects() {
    const DROPPED: &str = "RTS flow control is not supported by this port's driver, so this printer may run without flow control";
    let ports = FakePorts::new(vec![usb_port("COM3", Some("A1"))]);
    ports.warn_on_open(Some(DROPPED.to_string()));
    let (reporter, reported) = recording_reporter();
    let provider: Arc<dyn PortProvider> = ports.clone();
    let handler = SerialHandler::new(
        "kitchen".to_string(),
        serial_settings("COM3"),
        provider,
        reporter,
    );

    assert_eq!(handler.connect(), ConnectionStatus::Connected);

    assert_eq!(handler.last_failure(), None);
    let reported = reported.lock().unwrap().clone();
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].level, LogLevel::Warn);
    assert_eq!(reported[0].device.as_deref(), Some("kitchen"));
    assert_eq!(reported[0].message, DROPPED);
    handler.write(b"x").unwrap();
}

/// A port that opened but whose settings could not be applied, for a reason unrelated to the
/// settings, keeps being retried and names the reason.
#[test]
fn a_setup_failure_names_its_reason_and_can_be_retried() {
    let ports = FakePorts::new(vec![usb_port("COM3", Some("A1"))]);
    ports.fail_open(Some(OpenError::Failed(
        "Could not apply the port settings: Input/output error".to_string(),
    )));
    let mut settings = serial_settings("COM3");
    settings.auto_reconnect = true;
    let handler = handler(&ports, settings);

    assert_eq!(handler.connect(), ConnectionStatus::FailedToConnect);
    let failure = handler.last_failure().unwrap();
    assert_eq!(
        failure,
        "Could not set up COM3: Could not apply the port settings: Input/output error"
    );
    assert!(!failure.contains("another") && !failure.contains("in use"));
    handler.start_reconnect_loop();
    assert!(handler.is_reconnecting());

    ports.fail_open(None);
    assert!(eventually(Duration::from_secs(10), || handler.status()
        == ConnectionStatus::Connected));
    handler.shutdown();
}

/// A write that loses the device starts a reconnect loop just after releasing the port. An
/// operator's disconnect can land in that gap, before the loop exists to be stopped, and the loop
/// must not then reopen the port the operator closed.
#[test]
fn a_reconnect_loop_started_after_a_disconnect_does_not_reopen_the_port() {
    let ports = FakePorts::new(vec![usb_port("COM3", Some("A1"))]);
    let mut settings = serial_settings("COM3");
    settings.auto_reconnect = true;
    let handler = handler(&ports, settings);
    handler.disconnect();

    handler.start_reconnect_loop();

    assert!(eventually(Duration::from_secs(10), || !handler.is_reconnecting()));
    assert_eq!(handler.status(), ConnectionStatus::Disconnected);
    assert_eq!(ports.open_count(), 0);
}

#[test]
fn disconnect_stops_the_reconnect_loop_promptly() {
    let ports = FakePorts::new(vec![]);
    let mut settings = serial_settings("COM3");
    settings.auto_reconnect = true;
    settings.reconnect_delay_seconds = 3600;
    let handler = handler(&ports, settings);
    handler.connect();
    handler.start_reconnect_loop();
    assert!(handler.is_reconnecting());

    handler.disconnect();

    assert!(eventually(Duration::from_secs(5), || !handler.is_reconnecting()));
    assert_eq!(handler.status(), ConnectionStatus::Disconnected);
}

#[test]
fn shutdown_stops_the_reconnect_loop_promptly_and_for_good() {
    let ports = FakePorts::new(vec![]);
    let mut settings = serial_settings("COM3");
    settings.auto_reconnect = true;
    settings.reconnect_delay_seconds = 3600;
    let handler = handler(&ports, settings);
    handler.start_reconnect_loop();
    assert!(handler.is_reconnecting());

    handler.shutdown();

    assert!(eventually(Duration::from_secs(5), || !handler.is_reconnecting()));
    handler.start_reconnect_loop();
    assert!(!handler.is_reconnecting());
    assert_eq!(handler.status(), ConnectionStatus::Disconnected);
}

#[test]
fn disconnect_closes_an_open_port() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();

    handler.disconnect();

    assert_eq!(handler.status(), ConnectionStatus::Disconnected);
    assert!(handler.write(b"x").is_err());
}

#[test]
fn a_connected_port_that_is_still_there_is_present() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();

    assert_eq!(handler.check_presence(), Presence::Present);

    assert_eq!(handler.status(), ConnectionStatus::Connected);
    assert_eq!(ports.present_calls(), 1);
}

#[test]
fn a_connected_port_that_vanished_is_lost_and_reconnects() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let mut settings = serial_settings("COM3");
    settings.auto_reconnect = true;
    let handler = handler(&ports, settings);
    handler.connect();

    ports.set_ports(vec![]);

    assert_eq!(handler.check_presence(), Presence::Lost);
    assert_eq!(handler.status(), ConnectionStatus::NoDevice);
    assert!(handler.is_reconnecting());
    ports.set_ports(vec![usb_port("COM3", None)]);
    assert!(eventually(Duration::from_secs(3), || handler.status()
        == ConnectionStatus::Connected));
    handler.shutdown();
}

#[test]
fn a_port_the_check_misses_but_the_listing_still_holds_stays_connected() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let mut settings = serial_settings("COM3");
    settings.auto_reconnect = true;
    let handler = handler(&ports, settings);
    handler.connect();
    let opens = ports.open_count();
    ports.report_absent(true);

    assert_eq!(handler.check_presence(), Presence::Present);

    assert_eq!(handler.status(), ConnectionStatus::Connected);
    assert!(!handler.is_reconnecting());
    assert_eq!(ports.open_count(), opens);
    handler.write(b"x").unwrap();
    handler.shutdown();
}

#[test]
fn the_handler_writes_in_the_chunks_its_port_asks_for() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    ports.set_chunk_bytes(Some(3));
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();

    handler.write(b"0123456789").unwrap();

    assert_eq!(ports.write_sizes(), vec![3, 3, 3, 1]);
    assert_eq!(ports.written(), b"0123456789".to_vec());
}

#[test]
fn a_lost_port_without_auto_reconnect_does_not_retry() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();
    ports.set_ports(vec![]);

    assert_eq!(handler.check_presence(), Presence::Lost);

    assert_eq!(handler.status(), ConnectionStatus::NoDevice);
    assert!(!handler.is_reconnecting());
}

#[test]
fn a_closed_handler_is_not_checked() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));

    assert_eq!(handler.check_presence(), Presence::NotConnected);

    assert_eq!(ports.present_calls(), 0);
}

#[test]
fn a_port_that_was_lost_is_not_checked_again() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();
    ports.set_ports(vec![]);
    handler.check_presence();

    assert_eq!(handler.check_presence(), Presence::NotConnected);

    assert_eq!(ports.present_calls(), 1);
}

#[test]
fn a_handler_busy_writing_is_skipped() {
    let ports = FakePorts::new(vec![usb_port("COM3", None)]);
    let handler = handler(&ports, serial_settings("COM3"));
    handler.connect();
    ports.set_write_mode(WriteMode::Hold);
    let _release = ReleaseOnDrop(Arc::clone(&ports));
    let writer = {
        let handler = Arc::clone(&handler);
        std::thread::spawn(move || handler.write(b"x"))
    };
    assert!(ports.await_writes_started(1, Duration::from_secs(5)));
    ports.set_ports(vec![]);

    assert_eq!(handler.check_presence(), Presence::Skipped);

    assert_eq!(handler.status(), ConnectionStatus::Connected);
    assert_eq!(ports.present_calls(), 0);
    ports.release_writes();
    writer.join().unwrap().unwrap();
}
