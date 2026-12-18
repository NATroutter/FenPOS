//! A port provider that serves a scripted list of ports and scripted port behavior.
//!
//! Lets the serial handler and the connection manager be driven through every connection outcome
//! (absent port, busy port, unsupported setting, short write, lost device, a different adapter on
//! the same name) on any machine, with no serial hardware attached.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use fenpos_agent::device::settings::SerialSettings;
use fenpos_agent::enums::{Connection, FlowControl, LogLevel, Parity};
use fenpos_agent::logging::Reporter;
use fenpos_agent::serial::chunked::CHUNK_BYTES;
use fenpos_agent::serial::system::{OpenError, PortInfo, PortProvider, RawPort};

/// How the next writes to an opened port behave.
#[derive(Debug, Clone, Copy)]
pub enum WriteMode {
    /// Every byte is accepted.
    Accept,
    /// Bytes are accepted until this many have gone through in total, then every call times out
    /// having accepted nothing, the way a real port reports a stalled printer.
    Budget(usize),
    /// Every call fails with this error kind, the way a real port reports a lost device.
    Fail(io::ErrorKind),
    /// Every call waits this long and then accepts every byte, the way a write to a printer that
    /// is slow to drain holds its caller.
    Stall(Duration),
    /// Every call blocks until [`FakePorts::release_writes`], then accepts every byte. Unlike a
    /// stall it needs no sleep to hold a write open.
    Hold,
}

/// The longest a [`WriteMode::Hold`] write waits for [`FakePorts::release_writes`].
const HOLD_CEILING: Duration = Duration::from_secs(10);

/// Releases held writes when dropped, so a test that panics does not leave its writer blocked.
pub struct ReleaseOnDrop(pub Arc<FakePorts>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release_writes();
    }
}

struct State {
    ports: Vec<PortInfo>,
    open_failure: Option<OpenError>,
    open_warning: Option<String>,
    opened: Vec<String>,
    list_calls: usize,
    present_calls: usize,
    present_by_name: HashMap<String, usize>,
    /// `present` answers no for every port while this is set, whatever the list holds.
    report_absent: bool,
    /// The chunk size opened ports report, or `None` for the trait's default.
    chunk_bytes: Option<usize>,
    /// The length of every buffer handed to a write, in order.
    write_sizes: Vec<usize>,
    held: bool,
    mode: WriteMode,
    accepted: usize,
    written: Vec<u8>,
    /// Write calls that have begun, whether or not they have returned.
    writes_started: usize,
}

pub struct FakePorts {
    me: Weak<FakePorts>,
    state: Mutex<State>,
    changed: Condvar,
}

impl FakePorts {
    pub fn new(ports: Vec<PortInfo>) -> Arc<FakePorts> {
        Arc::new_cyclic(|me| FakePorts {
            me: me.clone(),
            state: Mutex::new(State {
                ports,
                open_failure: None,
                open_warning: None,
                opened: Vec::new(),
                list_calls: 0,
                present_calls: 0,
                present_by_name: HashMap::new(),
                report_absent: false,
                chunk_bytes: None,
                write_sizes: Vec::new(),
                held: true,
                mode: WriteMode::Accept,
                accepted: 0,
                written: Vec::new(),
                writes_started: 0,
            }),
            changed: Condvar::new(),
        })
    }

    /// Replaces the ports the system reports.
    pub fn set_ports(&self, ports: Vec<PortInfo>) {
        self.lock().ports = ports;
    }

    /// Makes every later `open` fail this way. `None` lets opens succeed again.
    pub fn fail_open(&self, failure: Option<OpenError>) {
        self.lock().open_failure = failure;
    }

    /// Makes every later port open with this warning, the way a driver that dropped a flow-control
    /// setting is reported. `None` opens them without one again.
    pub fn warn_on_open(&self, warning: Option<String>) {
        self.lock().open_warning = warning;
    }

    /// Makes `present` answer no for every port while the list still holds it, the way a
    /// presence check that reads a different source than the listing can disagree with it.
    pub fn report_absent(&self, absent: bool) {
        self.lock().report_absent = absent;
    }

    /// Makes every later port report `bytes` as its chunk size. `None` keeps the default.
    pub fn set_chunk_bytes(&self, bytes: Option<usize>) {
        self.lock().chunk_bytes = bytes;
    }

    /// The length of every buffer handed to a write on a port this provider opened.
    pub fn write_sizes(&self) -> Vec<usize> {
        self.lock().write_sizes.clone()
    }

    pub fn set_write_mode(&self, mode: WriteMode) {
        let mut state = self.lock();
        state.mode = mode;
        state.accepted = 0;
        state.held = true;
    }

    /// Every name `open` was called with, in order, including opens that failed.
    pub fn opened(&self) -> Vec<String> {
        self.lock().opened.clone()
    }

    pub fn open_count(&self) -> usize {
        self.lock().opened.len()
    }

    pub fn list_calls(&self) -> usize {
        self.lock().list_calls
    }

    pub fn present_calls(&self) -> usize {
        self.lock().present_calls
    }

    /// How often `present` was asked about the port called `name`.
    pub fn present_calls_for(&self, name: &str) -> usize {
        self.lock().present_by_name.get(name).copied().unwrap_or(0)
    }

    /// Lets every write held by [`WriteMode::Hold`] finish, now and later.
    pub fn release_writes(&self) {
        self.lock().held = false;
        self.changed.notify_all();
    }

    /// Every byte accepted by any port this provider opened.
    pub fn written(&self) -> Vec<u8> {
        self.lock().written.clone()
    }

    /// Blocks until at least `count` write calls have begun on ports this provider opened.
    pub fn await_writes_started(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        while state.writes_started < count {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = self
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    /// Blocks until `list` has been called at least `count` times in total.
    pub fn await_list_calls(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        while state.list_calls < count {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = self
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl PortProvider for FakePorts {
    fn list(&self) -> Vec<PortInfo> {
        let mut state = self.lock();
        state.list_calls += 1;
        self.changed.notify_all();
        state.ports.clone()
    }

    fn present(&self, port: &PortInfo) -> bool {
        let mut state = self.lock();
        state.present_calls += 1;
        *state.present_by_name.entry(port.name.clone()).or_insert(0) += 1;
        !state.report_absent && state.ports.iter().any(|listed| listed.name == port.name)
    }

    fn open(
        &self,
        port: &PortInfo,
        _settings: &SerialSettings,
    ) -> Result<Box<dyn RawPort + Send>, OpenError> {
        let mut state = self.lock();
        state.opened.push(port.name.clone());
        if let Some(failure) = state.open_failure.clone() {
            return Err(failure);
        }
        Ok(Box::new(FakeRawPort {
            ports: self.me.clone(),
            warning: state.open_warning.clone(),
            chunk_bytes: state.chunk_bytes,
        }))
    }
}

struct FakeRawPort {
    ports: Weak<FakePorts>,
    warning: Option<String>,
    chunk_bytes: Option<usize>,
}

impl RawPort for FakeRawPort {
    fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }

    fn chunk_bytes(&self) -> usize {
        self.chunk_bytes.unwrap_or(CHUNK_BYTES)
    }

    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(ports) = self.ports.upgrade() else {
            return Err(io::Error::other("provider dropped"));
        };
        let mut state = ports.lock();
        state.writes_started += 1;
        state.write_sizes.push(buf.len());
        ports.changed.notify_all();
        if let WriteMode::Stall(delay) = state.mode {
            // Released while waiting, so the test can still read the provider.
            drop(state);
            std::thread::sleep(delay);
            state = ports.lock();
        }
        if matches!(state.mode, WriteMode::Hold) {
            // Bounded, so a test that forgot to release fails instead of hanging.
            let deadline = Instant::now() + HOLD_CEILING;
            while state.held {
                let now = Instant::now();
                if now >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "held write timed out",
                    ));
                }
                state = ports
                    .changed
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        }
        let accepted = match state.mode {
            WriteMode::Accept | WriteMode::Stall(_) | WriteMode::Hold => buf.len(),
            WriteMode::Budget(total) => {
                let left = total.saturating_sub(state.accepted);
                if left == 0 {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"));
                }
                left.min(buf.len())
            }
            WriteMode::Fail(kind) => return Err(io::Error::new(kind, "fake device failure")),
        };
        state.accepted += accepted;
        state.written.extend_from_slice(&buf[..accepted]);
        Ok(accepted)
    }
}

/// A USB adapter as the system lists it.
pub fn usb_port(name: &str, serial: Option<&str>) -> PortInfo {
    PortInfo {
        name: name.to_string(),
        description: "FT232R USB UART".to_string(),
        vendor_id: 0x0403,
        product_id: 0x6001,
        serial_number: serial.map(str::to_string),
        connection: Connection::Serial,
    }
}

/// A USB printer-class device as the system lists it.
pub fn usb_printer_port(name: &str, serial: Option<&str>) -> PortInfo {
    PortInfo {
        name: name.to_string(),
        description: "POS58 Printer".to_string(),
        vendor_id: 0x0416,
        product_id: 0x5011,
        serial_number: serial.map(str::to_string),
        connection: Connection::UsbPrinter,
    }
}

/// Settings for a device on `port` that connects by hand and never retries.
pub fn serial_settings(port: &str) -> SerialSettings {
    SerialSettings {
        port: port.to_string(),
        connection: Connection::Serial,
        baud_rate: 9600,
        data_bits: 8,
        stop_bits: 1,
        parity: Parity::None,
        flow_control: FlowControl::None,
        auto_connect: false,
        auto_reconnect: false,
        reconnect_delay_seconds: 1,
        write_timeout_ms: 1000,
    }
}

/// One line the reporter received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reported {
    pub level: LogLevel,
    pub device: Option<String>,
    pub message: String,
}

/// A reporter that records every line, and the record it writes to.
pub fn recording_reporter() -> (Reporter, Arc<Mutex<Vec<Reported>>>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&lines);
    let reporter: Reporter = Arc::new(move |level, device, message| {
        sink.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Reported {
                level,
                device: device.map(str::to_string),
                message: message.to_string(),
            });
    });
    (reporter, lines)
}

/// Polls `done` until it holds or the timeout elapses.
pub fn eventually(timeout: Duration, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}
