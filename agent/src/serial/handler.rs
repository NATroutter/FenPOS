//! Owns the port for one printer, a serial port or a USB printer: opening it, writing to it, and
//! reopening it when the device disappears.
//!
//! A receipt printer is write-only for the agent's purposes, so there is no read loop. Nothing
//! the printer sends back is interpreted.
//!
//! Threading: [`PrinterPort::write`] is called by the device's single queue worker, while
//! [`SerialHandler::connect`] and [`SerialHandler::disconnect`] can arrive from the console or the
//! link at any moment. All three take the same lock, so the port cannot be closed midway through
//! a write, which would leave the printer holding half an ESC/POS command. The presence checker
//! takes that lock too, through [`SerialHandler::check_presence`], but only with `try_lock`, so it
//! skips a port that is busy rather than waiting. The status sits behind its own small lock so
//! status queries never wait behind a slow write.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::device::settings::SerialSettings;
use crate::enums::{ConnectionStatus, LogLevel};
use crate::logging::{self, Reporter};
use crate::serial::chunked;
use crate::serial::port::{PrinterPort, PrinterWriteError};
use crate::serial::system::{OpenError, PortInfo, PortProvider, RawPort, port_matches};

/// How many absent-port attempts pass between warnings.
///
/// At the minimum reconnect delay of one second, a warning on every attempt is a line a second
/// for as long as a printer stays unplugged, which buries everything else in the log. Going
/// silent is worse, because a retry loop that says nothing reads exactly like one that died. So
/// the first attempt is reported, then one in sixty, each carrying the count.
const ABSENT_PORT_LOG_INTERVAL: u32 = 60;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The USB identity of the device last connected.
///
/// The serial number is preferred. Many inexpensive adapters leave it blank, so vendor and
/// product id are the fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DeviceIdentity {
    serial_number: Option<String>,
    vendor_id: i32,
    product_id: i32,
}

impl DeviceIdentity {
    fn of(port: &PortInfo) -> DeviceIdentity {
        DeviceIdentity {
            serial_number: port.serial_number.clone(),
            vendor_id: port.vendor_id,
            product_id: port.product_id,
        }
    }

    fn matches(&self, candidate: &PortInfo) -> bool {
        match self.serial_number.as_deref() {
            Some(serial) if !serial.trim().is_empty() => {
                candidate.serial_number.as_deref() == Some(serial)
            }
            _ => self.vendor_id == candidate.vendor_id && self.product_id == candidate.product_id,
        }
    }
}

/// Everything guarded by the port lock.
struct PortState {
    port: Option<Box<dyn RawPort + Send>>,
    /// Identity of the device this handler last opened, captured rather than configured. On
    /// reconnect it tells the printer coming back apart from a different device that has taken
    /// over the same port name.
    known_identity: Option<DeviceIdentity>,
    /// Why the last connect failed, for the reply to a manual connect.
    last_failure: Option<String>,
    /// The last connect found a setting this port can never carry. Retrying cannot fix that, so
    /// no reconnect loop starts until a connect gets past it.
    settings_unsupported: bool,
    /// The listing entry the open port came from, which is what the idle check asks the provider
    /// about. Set with `port` and cleared whenever the port closes.
    listed: Option<PortInfo>,
}

/// What one idle check found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// A write or a connect holds the port, so nothing was checked. Both have their own way of
    /// noticing a lost device.
    Skipped,
    /// The port is closed or unusable, so there is nothing to check.
    NotConnected,
    /// The port is still attached.
    Present,
    /// The port was gone. The device is now `NO_DEVICE` and reconnecting if it is configured to.
    Lost,
}

/// Tells one reconnect loop to stop, and wakes it from its wait.
struct StopSignal {
    stopped: Mutex<bool>,
    wake: Condvar,
}

impl StopSignal {
    fn new() -> Arc<StopSignal> {
        Arc::new(StopSignal {
            stopped: Mutex::new(false),
            wake: Condvar::new(),
        })
    }

    fn stop(&self) {
        *lock(&self.stopped) = true;
        self.wake.notify_all();
    }

    fn is_stopped(&self) -> bool {
        *lock(&self.stopped)
    }

    /// Waits for `delay`, returning early with `true` once stopped.
    fn wait(&self, delay: Duration) -> bool {
        let deadline = Instant::now() + delay;
        let mut stopped = lock(&self.stopped);
        while !*stopped {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            stopped = self
                .wake
                .wait_timeout(stopped, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        true
    }
}

struct ReconnectLoop {
    signal: Arc<StopSignal>,
    thread: JoinHandle<()>,
}

/// One printer's port, serial or USB.
pub struct SerialHandler {
    me: Weak<SerialHandler>,
    device: String,
    settings: SerialSettings,
    provider: Arc<dyn PortProvider>,
    reporter: Reporter,
    state: Mutex<PortState>,
    status: Mutex<ConnectionStatus>,
    /// Set once [`SerialHandler::shutdown`] runs. Nothing reconnects after that.
    shutting_down: AtomicBool,
    /// Attempts since the port was last seen, for the log interval. Reset by a connect, which
    /// can arrive from another thread while the loop is counting.
    absent_attempts: AtomicU32,
    reconnect: Mutex<Option<ReconnectLoop>>,
}

impl SerialHandler {
    /// A handler for `device`, disconnected until [`SerialHandler::connect`] runs.
    ///
    /// Everything is logged locally. `reporter` also receives what the operator watching the
    /// panel must act on: a setting this platform or driver cannot apply, or one the driver
    /// dropped. It is expected to log locally as well, so those lines are not logged a second time
    /// here.
    pub fn new(
        device: String,
        settings: SerialSettings,
        provider: Arc<dyn PortProvider>,
        reporter: Reporter,
    ) -> Arc<SerialHandler> {
        Arc::new_cyclic(|me| SerialHandler {
            me: me.clone(),
            device,
            settings,
            provider,
            reporter,
            state: Mutex::new(PortState {
                port: None,
                known_identity: None,
                last_failure: None,
                settings_unsupported: false,
                listed: None,
            }),
            status: Mutex::new(ConnectionStatus::Disconnected),
            shutting_down: AtomicBool::new(false),
            absent_attempts: AtomicU32::new(0),
            reconnect: Mutex::new(None),
        })
    }

    /// The serial settings this handler was created for.
    pub fn settings(&self) -> &SerialSettings {
        &self.settings
    }

    /// Why the last connect failed, or `None` after a successful one.
    pub fn last_failure(&self) -> Option<String> {
        lock(&self.state).last_failure.clone()
    }

    /// Whether a reconnect loop is running.
    pub fn is_reconnecting(&self) -> bool {
        lock(&self.reconnect)
            .as_ref()
            .is_some_and(|running| !running.thread.is_finished())
    }

    fn set_status(&self, status: ConnectionStatus) {
        *lock(&self.status) = status;
    }

    fn tag(&self) -> String {
        format!("[{}]", self.device)
    }

    /// Opens the configured port, returning the resulting status. Does nothing if it is already
    /// open.
    ///
    /// Failure is reported through the status rather than an error: connecting is routinely
    /// attempted against hardware that is not present, and a background reconnect has nowhere to
    /// send an error to.
    pub fn connect(&self) -> ConnectionStatus {
        let mut state = lock(&self.state);
        self.connect_locked(&mut state)
    }

    fn connect_locked(&self, state: &mut PortState) -> ConnectionStatus {
        let current = self.status();
        if current.is_usable() && state.port.is_some() {
            return current;
        }
        let port_name = &self.settings.port;
        // The name comes from the server, and an unchecked path is a way for a config sync to
        // open /dev/tty, the process's own terminal, and write ESC/POS bytes at whoever is
        // attached. The panel builds its picker from a scan, so a real configuration always
        // names something in this list.
        let listed = self
            .provider
            .list()
            .into_iter()
            .find(|candidate| port_matches(port_name, &candidate.name));
        let Some(listed) = listed else {
            return self.fail_missing(state);
        };
        // A replug cannot change what kind of port a name is, so a mismatch is a configuration
        // error. It is refused before any open and never retried.
        if listed.connection != self.settings.connection {
            let reason = format!(
                "{} is a {} port, but this device uses a {} connection. Change its connection type in the panel.",
                listed.name,
                listed.connection.label(),
                self.settings.connection.label()
            );
            (self.reporter)(LogLevel::Warn, Some(&self.device), &reason);
            state.last_failure = Some(reason);
            state.settings_unsupported = true;
            self.set_status(ConnectionStatus::FailedToConnect);
            return ConnectionStatus::FailedToConnect;
        }

        match self.provider.open(&listed, &self.settings) {
            Ok(mut port) => {
                if let Some(warning) = port.take_warning() {
                    (self.reporter)(LogLevel::Warn, Some(&self.device), &warning);
                }
                state.port = Some(port);
                state.known_identity = Some(DeviceIdentity::of(&listed));
                state.listed = Some(listed);
                state.last_failure = None;
                state.settings_unsupported = false;
                self.set_status(ConnectionStatus::Connected);
                self.absent_attempts.store(0, Ordering::Relaxed);
                logging::info(&format!("{} Connected to {port_name}", self.tag()));
                ConnectionStatus::Connected
            }
            Err(OpenError::NotFound) => self.fail_missing(state),
            Err(OpenError::Busy(reason)) => {
                let message =
                    format!("Could not open {port_name}. Another program may be using it.");
                logging::error(&format!("{} {message}", self.tag()));
                logging::debug(&format!("{} {reason}", self.tag()));
                state.last_failure = Some(message);
                state.settings_unsupported = false;
                self.set_status(ConnectionStatus::FailedToConnect);
                ConnectionStatus::FailedToConnect
            }
            Err(OpenError::Failed(reason)) => {
                let message = format!("Could not set up {port_name}: {reason}");
                logging::error(&format!("{} {message}", self.tag()));
                state.last_failure = Some(message);
                state.settings_unsupported = false;
                self.set_status(ConnectionStatus::FailedToConnect);
                ConnectionStatus::FailedToConnect
            }
            Err(OpenError::Unsupported(reason)) => {
                (self.reporter)(LogLevel::Warn, Some(&self.device), &reason);
                state.last_failure = Some(reason);
                state.settings_unsupported = true;
                self.set_status(ConnectionStatus::FailedToConnect);
                ConnectionStatus::FailedToConnect
            }
        }
    }

    fn fail_missing(&self, state: &mut PortState) -> ConnectionStatus {
        let message = format!("No such port: {}", self.settings.port);
        logging::error(&format!("{} {message}", self.tag()));
        state.last_failure = Some(message);
        state.settings_unsupported = false;
        self.set_status(ConnectionStatus::NoDevice);
        ConnectionStatus::NoDevice
    }

    /// Closes the port and stops any reconnect loop. Does nothing to a closed port beyond that.
    pub fn disconnect(&self) {
        self.stop_reconnect_loop();
        let mut state = lock(&self.state);
        state.port = None;
        state.listed = None;
        self.set_status(ConnectionStatus::Disconnected);
        logging::info(&format!("{} Disconnected", self.tag()));
    }

    /// Closes the port for good and stops any reconnect loop.
    ///
    /// Called once during shutdown and when the device is removed or replaced. Unlike
    /// [`SerialHandler::disconnect`] nothing can reopen the port afterwards.
    pub fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        self.stop_reconnect_loop();
        let mut state = lock(&self.state);
        state.port = None;
        state.listed = None;
        self.set_status(ConnectionStatus::Disconnected);
    }

    fn stop_reconnect_loop(&self) {
        if let Some(running) = lock(&self.reconnect).as_ref() {
            running.signal.stop();
        }
    }

    /// Starts retrying the connection in the background, if the device is configured to
    /// reconnect, no loop is already running, and the last connect did not find a setting this
    /// port can never carry.
    pub fn start_reconnect_loop(&self) {
        if self.shutting_down.load(Ordering::SeqCst) || !self.settings.auto_reconnect {
            return;
        }
        if lock(&self.state).settings_unsupported {
            return;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let mut reconnect = lock(&self.reconnect);
        // A loop that was told to stop is on its way out, so it does not count as running.
        if reconnect
            .as_ref()
            .is_some_and(|running| !running.thread.is_finished() && !running.signal.is_stopped())
        {
            return;
        }
        let delay = self.settings.reconnect_delay();
        logging::info(&format!(
            "{} Retrying every {}s until the device returns",
            self.tag(),
            delay.as_secs()
        ));
        let signal = StopSignal::new();
        let loop_signal = Arc::clone(&signal);
        let spawned = thread::Builder::new()
            .name(format!("fenpos-agent-reconnect-{}", self.device))
            .spawn(move || me.reconnect_until_connected(delay, &loop_signal));
        match spawned {
            Ok(thread) => *reconnect = Some(ReconnectLoop { signal, thread }),
            Err(e) => logging::error(&format!("{} Could not start retrying: {e}", self.tag())),
        }
    }

    /// Retries until the device answers, saying what each attempt found.
    ///
    /// [`SerialHandler::connect`] already reports attempts where the port exists but will not
    /// open, so this only adds the case where it is not there at all.
    fn reconnect_until_connected(&self, delay: Duration, signal: &StopSignal) {
        loop {
            if signal.wait(delay) {
                if self.shutting_down.load(Ordering::SeqCst) {
                    logging::info(&format!(
                        "{} Stopped retrying: the agent is shutting down",
                        self.tag()
                    ));
                } else {
                    logging::info(&format!(
                        "{} Stopped retrying: the device was disconnected",
                        self.tag()
                    ));
                }
                return;
            }
            if self.shutting_down.load(Ordering::SeqCst) || self.status().is_usable() {
                return;
            }
            if !self.is_expected_device() {
                continue;
            }
            let mut state = lock(&self.state);
            // Checked under the port lock, so a disconnect that has already stopped this loop
            // cannot be undone by a connect that was about to start. A loop started just after
            // a disconnect, by a write that lost the device a moment before, finds the port
            // disconnected and leaves it that way.
            if signal.is_stopped()
                || self.shutting_down.load(Ordering::SeqCst)
                || self.status() == ConnectionStatus::Disconnected
            {
                return;
            }
            let status = self.connect_locked(&mut state);
            if status.is_usable() || state.settings_unsupported {
                return;
            }
        }
    }

    /// Whether the port now carrying this device's name is the device last connected.
    ///
    /// Port names are not stable: `/dev/ttyUSB0` can belong to a different adapter after a
    /// reboot, and reconnecting blindly would send receipts to whatever hardware answers. When
    /// nothing has been connected yet there is no identity to contradict, so any device passes.
    /// Both ways of saying no are logged here, because this is the only place that knows which
    /// one it was.
    fn is_expected_device(&self) -> bool {
        let port_name = &self.settings.port;
        let expected = lock(&self.state).known_identity.clone();
        let ports = self.provider.list();
        if let Some(candidate) = ports.iter().find(|p| port_matches(port_name, &p.name)) {
            return match expected {
                None => true,
                Some(identity) if identity.matches(candidate) => true,
                Some(_) => {
                    logging::warn(&format!(
                        "{} Port {port_name} is now a different device; not reconnecting",
                        self.tag()
                    ));
                    false
                }
            };
        }
        let attempt = self.absent_attempts.fetch_add(1, Ordering::Relaxed) + 1;
        if attempt == 1 || attempt.is_multiple_of(ABSENT_PORT_LOG_INTERVAL) {
            logging::warn(&format!(
                "{} Port {port_name} is not present; still retrying (attempt {attempt})",
                self.tag()
            ));
        }
        false
    }

    /// Marks the device lost and closes the port. The caller starts reconnecting once it has
    /// released the port lock.
    fn handle_lost_device(&self, state: &mut PortState, reason: &str) {
        logging::error(&format!("{} {reason}", self.tag()));
        state.port = None;
        state.listed = None;
        self.set_status(ConnectionStatus::NoDevice);
    }

    /// Asks the provider whether an open, idle port is still attached, and runs the lost-device
    /// path when it is not.
    ///
    /// The cheap check can read a narrower source than the listing does, as on Windows, where a
    /// COM port can be listed without being registered as a serial device. So a negative answer is
    /// confirmed against one listing before the port counts as gone. A positive answer never lists.
    ///
    /// Never waits for the port lock. A write holds it for as long as the printer takes to drain,
    /// and a write that loses the device reports that itself, so there is nothing to add by
    /// queueing behind it. A connect holds it too, and is just as able to find a missing port.
    pub fn check_presence(&self) -> Presence {
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return Presence::Skipped,
        };
        let usable = self.status().is_usable();
        let Some(listed) = state
            .listed
            .clone()
            .filter(|_| state.port.is_some() && usable)
        else {
            return Presence::NotConnected;
        };
        if self.provider.present(&listed)
            || self
                .provider
                .list()
                .iter()
                .any(|port| port_matches(&self.settings.port, &port.name))
        {
            return Presence::Present;
        }
        self.handle_lost_device(
            &mut state,
            &format!("Port {} disappeared while idle", self.settings.port),
        );
        drop(state);
        self.start_reconnect_loop();
        Presence::Lost
    }
}

impl PrinterPort for SerialHandler {
    fn device_name(&self) -> &str {
        &self.device
    }

    fn status(&self) -> ConnectionStatus {
        *lock(&self.status)
    }

    fn write(&self, payload: &[u8]) -> Result<(), PrinterWriteError> {
        let mut state = lock(&self.state);
        let usable = self.status().is_usable();
        let Some(port) = state.port.as_mut().filter(|_| usable) else {
            return Err(PrinterWriteError::new(format!(
                "{} Port is not open",
                self.tag()
            )));
        };

        let chunk_bytes = port.chunk_bytes();
        match chunked::write_all(|chunk| port.write(chunk), payload, chunk_bytes) {
            Ok(written) if written == payload.len() => Ok(()),
            // A partial write leaves the printer mid-command, so it is a failure even though some
            // bytes arrived. The port itself is still there, so the connection stays.
            Ok(written) => Err(PrinterWriteError::new(format!(
                "{} Wrote only {written} of {} bytes before timing out",
                self.tag(),
                payload.len()
            ))),
            Err(error) => {
                self.handle_lost_device(&mut state, &format!("Write failed: {}", error.source));
                drop(state);
                self.start_reconnect_loop();
                Err(PrinterWriteError::with_source(
                    format!("{} Write failed", self.tag()),
                    error,
                ))
            }
        }
    }
}
