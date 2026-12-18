//! Owns one [`SerialHandler`] per device the server has told this agent about.
//!
//! Handlers are keyed by device name because that is the identity the rest of the system uses:
//! dispatched jobs, job records and console commands all name a device, never a port. Shutdown is
//! centralised here, so every port is closed by one call on exit.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::device::settings::Device;
use crate::enums::{ConnectionStatus, LogLevel};
use crate::logging::{self, Reporter};
use crate::serial::handler::SerialHandler;
use crate::serial::port::PrinterPort;
use crate::serial::presence::{
    OnChange, PRESENCE_INTERVAL, PresenceChecker, SharedHandlers, SharedOnChange,
};
use crate::serial::system::{PortProvider, notice};

/// The printer handlers for the current device set, serial and USB.
pub struct DeviceConnectionManager {
    provider: Arc<dyn PortProvider>,
    reporter: Reporter,
    /// In the order devices first appeared, which is the order the console lists them in.
    handlers: SharedHandlers,
    /// Called when the idle check finds a port gone. Shared with the checker.
    on_change: SharedOnChange,
    /// The one thread that watches every connected port for an unplug.
    checker: Mutex<PresenceChecker>,
}

impl DeviceConnectionManager {
    /// A manager holding no handlers. Ports open only once [`Self::apply_devices`] runs against
    /// a device set the server pushed.
    pub fn new(provider: Arc<dyn PortProvider>, reporter: Reporter) -> DeviceConnectionManager {
        Self::with_presence_interval(provider, reporter, PRESENCE_INTERVAL)
    }

    /// Like [`Self::new`], with the idle check running every `interval`.
    pub fn with_presence_interval(
        provider: Arc<dyn PortProvider>,
        reporter: Reporter,
        interval: Duration,
    ) -> DeviceConnectionManager {
        let handlers: SharedHandlers = Arc::new(Mutex::new(Vec::new()));
        let on_change: SharedOnChange = Arc::new(Mutex::new(None));
        let checker =
            PresenceChecker::start(Arc::clone(&handlers), Arc::clone(&on_change), interval);
        DeviceConnectionManager {
            provider,
            reporter,
            handlers,
            on_change,
            checker: Mutex::new(checker),
        }
    }

    /// Sets what is called after an idle check finds a port gone, once per check however many
    /// ports it lost. Replaces any earlier hook.
    pub fn on_change(&self, hook: OnChange) {
        *self
            .on_change
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(hook);
    }

    fn handlers(&self) -> MutexGuard<'_, Vec<(String, Arc<SerialHandler>)>> {
        self.handlers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Brings the open ports into line with `devices`.
    ///
    /// A device whose serial settings are unchanged keeps its handler, and therefore its open
    /// port, untouched. The server sends a whole snapshot on every reconnect, so rebuilding
    /// wholesale would drop every printer's connection each time the link blipped.
    ///
    /// A device that fails to open does not stop the others: a printer being unplugged is an
    /// operational condition and the remaining printers should still serve. Devices configured
    /// to reconnect begin retrying immediately.
    pub fn apply_devices(&self, devices: &[Device]) {
        let mut handlers = self.handlers();

        handlers.retain(|(name, handler)| {
            let wanted = devices.iter().any(|device| &device.name == name);
            if !wanted {
                handler.shutdown();
                logging::info(&format!("[{name}] Removed; port closed"));
            }
            wanted
        });

        for device in devices {
            let existing = handlers.iter().position(|(name, _)| name == &device.name);
            if let Some(index) = existing {
                let handler = &handlers[index].1;
                if handler.settings() == &device.serial {
                    continue;
                }
                // Settings that reach the driver, such as baud rate, parity and flow control,
                // can only be applied by reopening, so a changed port gets a new handler.
                handler.shutdown();
                logging::info(&format!(
                    "[{}] Serial settings changed; reopening",
                    device.name
                ));
                handlers[index].1 = self.open(device);
            } else {
                let handler = self.open(device);
                handlers.push((device.name.clone(), handler));
            }
        }
    }

    /// Creates a handler for a device and connects it if it is set to open on its own.
    ///
    /// A setting this platform runs differently from how it was configured is reported here,
    /// once per handler, rather than on every connect, which a reconnect loop repeats.
    fn open(&self, device: &Device) -> Arc<SerialHandler> {
        if let Some(message) = notice(&device.serial) {
            (self.reporter)(LogLevel::Warn, Some(&device.name), message);
        }
        let handler = SerialHandler::new(
            device.name.clone(),
            device.serial.clone(),
            Arc::clone(&self.provider),
            Arc::clone(&self.reporter),
        );
        if device.serial.auto_connect && !handler.connect().is_usable() {
            handler.start_reconnect_loop();
        }
        handler
    }

    /// The port for a device, or `None` if this agent has no such device.
    pub fn port(&self, device: &str) -> Option<Arc<dyn PrinterPort>> {
        self.handler(device)
            .map(|handler| handler as Arc<dyn PrinterPort>)
    }

    /// The handler for a device, for lifecycle operations from the console and the link.
    pub fn handler(&self, device: &str) -> Option<Arc<SerialHandler>> {
        self.handlers()
            .iter()
            .find(|(name, _)| name == device)
            .map(|(_, handler)| Arc::clone(handler))
    }

    /// The connection state of a device, `Disconnected` when this agent has no such device.
    pub fn status(&self, device: &str) -> ConnectionStatus {
        self.handler(device)
            .map_or(ConnectionStatus::Disconnected, |handler| handler.status())
    }

    /// Every device name that has a handler, in the order the devices first appeared.
    pub fn device_names(&self) -> Vec<String> {
        self.handlers()
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Closes every port for good. Called once during shutdown.
    pub fn shutdown(&self) {
        // Stopped first, so no check can start a reconnect on a port that is being closed.
        self.checker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .stop();
        let mut handlers = self.handlers();
        for (_, handler) in handlers.iter() {
            handler.shutdown();
        }
        handlers.clear();
        logging::info("All printer ports closed");
    }
}
