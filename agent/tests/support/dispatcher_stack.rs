//! The dispatcher assembled the way the agent assembles it, over fake serial ports.
//!
//! Registry, connection manager, print service and dispatcher are the real ones. The print
//! service finds its ports through the connection manager, exactly as in the agent, so a queued
//! job and a raw write reach the same fake port. The configuration callback mirrors the agent's:
//! it replaces the device set, tells the dispatcher which names dropped out, and brings the serial
//! layer and the queues into line.

use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use chrono::Utc;
use fenpos_agent::device::registry::DeviceRegistry;
use fenpos_agent::enums::{Codepage, Connection, FlowControl, Parity};
use fenpos_agent::link::agent_log::AgentLog;
use fenpos_agent::link::dispatcher::{
    ApplyConfig, DispatcherDeps, LinkDispatcher, dropped_devices_message,
};
use fenpos_agent::link::frames::{AgentFrame, ConfigSync, DeviceConfig};
use fenpos_agent::link::{FrameSender, NoLink};
use fenpos_agent::logging;
use fenpos_agent::print::service::{PortLookup, PrintService};
use fenpos_agent::print::settings::JobSettings;
use fenpos_agent::serial::manager::DeviceConnectionManager;
use fenpos_agent::serial::port::PrinterPort;
use fenpos_agent::serial::system::PortProvider;

use super::fake_ports::{FakePorts, usb_port};

/// The port every fixture device is configured on, and the one the fake system lists.
pub const PORT: &str = "COM3";

/// Records every frame the dispatcher sends, as a connected link would take it.
#[derive(Default)]
pub struct RecordingSender {
    frames: Mutex<Vec<AgentFrame>>,
}

impl RecordingSender {
    pub fn frames(&self) -> Vec<AgentFrame> {
        self.frames.lock().unwrap().clone()
    }

    pub fn clear(&self) {
        self.frames.lock().unwrap().clear();
    }
}

impl FrameSender for RecordingSender {
    fn send(&self, frame: AgentFrame) -> bool {
        self.frames.lock().unwrap().push(frame);
        true
    }
}

pub struct Stack {
    pub registry: Arc<DeviceRegistry>,
    pub ports: Arc<FakePorts>,
    pub connections: Arc<DeviceConnectionManager>,
    pub printing: Arc<PrintService>,
    pub dispatcher: Arc<LinkDispatcher>,
    /// Every device set the configuration callback was handed, in order.
    pub applied: Arc<Mutex<Vec<Vec<DeviceConfig>>>>,
    /// The configuration callback itself, for a test that replaces the device set without a
    /// frame, the way unpairing does.
    pub apply_config: ApplyConfig,
}

impl Stack {
    pub fn new() -> Stack {
        Stack::with_apply_hook(Arc::new(|| {}))
    }

    /// A stack whose configuration callback runs `hook` first, so a test can make it fail.
    pub fn with_apply_hook(hook: Arc<dyn Fn() + Send + Sync>) -> Stack {
        let registry = Arc::new(DeviceRegistry::new());
        let ports = FakePorts::new(vec![usb_port(PORT, Some("A1"))]);
        let provider: Arc<dyn PortProvider> = ports.clone();
        let local = AgentLog::new(Arc::new(NoLink));
        let connections = Arc::new(DeviceConnectionManager::new(
            provider.clone(),
            local.reporter(),
        ));
        let lookup: PortLookup = {
            let connections = connections.clone();
            Arc::new(move |name: &str| connections.port(name))
        };
        let printing = Arc::new(PrintService::new(
            JobSettings {
                retention: Duration::from_secs(600),
                max_records: 500,
                shutdown_grace: Duration::from_millis(200),
            },
            lookup,
            Arc::new(Utc::now),
        ));
        let applied = Arc::new(Mutex::new(Vec::new()));
        let slot: Arc<OnceLock<Weak<LinkDispatcher>>> = Arc::new(OnceLock::new());

        let apply_config: ApplyConfig = {
            let registry = registry.clone();
            let connections = connections.clone();
            let printing = printing.clone();
            let applied = applied.clone();
            let slot = slot.clone();
            Arc::new(move |wire: Vec<DeviceConfig>, jobs, _agent| {
                hook();
                applied.lock().unwrap().push(wire.clone());
                let before = registry.names();
                let dropped = registry.apply(wire);
                if let Some(message) = dropped_devices_message(&dropped) {
                    logging::warn(&message);
                }
                let after = registry.names();
                if let Some(dispatcher) = slot.get().and_then(Weak::upgrade) {
                    for name in before.iter().filter(|name| !after.contains(name)) {
                        dispatcher.forget_device(name);
                    }
                }
                let devices = registry.all();
                connections.apply_devices(&devices);
                printing.apply_devices(&devices);
                printing.settings(jobs.map_or(JobSettings::DEFAULTS, |jobs| jobs.settings()));
            })
        };

        let dispatcher = Arc::new(LinkDispatcher::new(DispatcherDeps {
            registry: registry.clone(),
            printing: printing.clone(),
            connections: connections.clone(),
            ports: provider,
            log: local,
            apply_config: apply_config.clone(),
        }));
        let _ = slot.set(Arc::downgrade(&dispatcher));

        Stack {
            registry,
            ports,
            connections,
            printing,
            dispatcher,
            applied,
            apply_config,
        }
    }

    /// The port behind a configured device, as a raw write would reach it.
    pub fn port(&self, device: &str) -> Option<Arc<dyn PrinterPort>> {
        self.connections.port(device)
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        self.printing.shutdown(Duration::from_secs(2));
        self.connections.shutdown();
    }
}

/// A device on [`PORT`] that opens as soon as it is configured, with room for `depth` jobs.
pub fn device_with_depth(name: &str, depth: u32) -> DeviceConfig {
    DeviceConfig {
        name: name.to_string(),
        port: PORT.to_string(),
        baud_rate: 19200,
        data_bits: 8,
        stop_bits: 1,
        parity: Parity::None,
        flow_control: FlowControl::None,
        write_timeout_ms: 5000,
        auto_connect: true,
        auto_reconnect: false,
        reconnect_delay_seconds: 5,
        columns: 32,
        codepage: Codepage::Cp858,
        paused: false,
        max_queue_depth: depth,
        connection: Connection::Serial,
    }
}

pub fn device(name: &str) -> DeviceConfig {
    device_with_depth(name, 10)
}

/// A snapshot carrying `devices` and nothing else, so job and agent settings fall back to their
/// defaults.
pub fn sync(devices: Vec<DeviceConfig>) -> ConfigSync {
    ConfigSync {
        devices,
        assets: Vec::new(),
        jobs: None,
        agent: None,
    }
}
