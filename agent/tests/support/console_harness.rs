//! A whole agent over fake ports, driven the way the console drives it: from a plain thread, one
//! typed line at a time, with every line of command output captured.
//!
//! The agent runs on a runtime this harness owns, so the test body itself is an ordinary thread
//! outside any runtime, as the console's own thread is.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use fenpos_agent::agent::{Agent, AgentOptions};
use fenpos_agent::console::manager::dispatch_line;
use fenpos_agent::console::output::ConsoleOutput;
use fenpos_agent::enums::{Codepage, Connection, FlowControl, Parity};
use fenpos_agent::link::frames::DeviceConfig;
use fenpos_agent::logging;
use fenpos_agent::print::settings::{AgentSettings, JobSettings};
use fenpos_agent::serial::system::{PortInfo, PortProvider};
use tokio::runtime::Runtime;

use super::fake_link_server::TempDir;
use super::fake_ports::{FakePorts, usb_port};

/// The port every harness device is configured on, and the one the fake system lists.
pub const PORT: &str = "ttyUSB0";

/// Every log line written to the console in this process. Shared by all tests in a binary, so a
/// test looks for a line only it could have produced.
pub fn logged() -> Vec<String> {
    capture().lock().unwrap().clone()
}

fn capture() -> &'static Arc<Mutex<Vec<String>>> {
    static LINES: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    LINES.get_or_init(|| {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = lines.clone();
        logging::set_console_sink(Box::new(move |line: &str| {
            sink.lock().unwrap().push(line.to_string());
        }));
        lines
    })
}

pub struct ConsoleHarness {
    pub agent: Arc<Agent>,
    pub ports: Arc<FakePorts>,
    pub dir: TempDir,
    runtime: Option<Runtime>,
}

impl ConsoleHarness {
    /// An unpaired agent whose system lists one USB adapter on [`PORT`].
    pub fn start(tag: &str) -> ConsoleHarness {
        ConsoleHarness::start_with(tag, vec![usb_port(PORT, Some("A1"))], &[])
    }

    /// An agent over `ports`, started with `env` as its environment.
    pub fn start_with(tag: &str, ports: Vec<PortInfo>, env: &[(&str, &str)]) -> ConsoleHarness {
        capture();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let dir = TempDir::new(tag);
        let ports = FakePorts::new(ports);
        let provider: Arc<dyn PortProvider> = ports.clone();
        let map: HashMap<String, String> = env
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        let options = AgentOptions {
            work_dir: dir.path().to_path_buf(),
            provider,
            env: Box::new(move |name| map.get(name).cloned()),
            startup_errors: Vec::new(),
        };
        let agent = runtime
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(15), Agent::start(options)).await
            })
            .expect("the agent started in time")
            .expect("the agent started");
        ConsoleHarness {
            agent,
            ports,
            dir,
            runtime: Some(runtime),
        }
    }

    /// Types `line` at the console and returns what it printed.
    pub fn run(&self, line: &str) -> Vec<String> {
        let (out, lines) = ConsoleOutput::capture();
        dispatch_line(line, &self.agent, &out);
        lines.lock().unwrap().clone()
    }

    /// Adopts `devices` as if the server had pushed them.
    pub fn configure(&self, devices: Vec<DeviceConfig>) {
        self.agent
            .apply_config(devices, JobSettings::DEFAULTS, AgentSettings::DEFAULTS);
    }

    /// Runs `future` on the agent's runtime.
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime.as_ref().unwrap().block_on(future)
    }
}

impl Drop for ConsoleHarness {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            let agent = self.agent.clone();
            runtime.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(10), agent.shutdown()).await;
            });
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

/// A device on [`PORT`] that opens as soon as it is configured, with room for ten jobs.
pub fn device(name: &str) -> DeviceConfig {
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
        max_queue_depth: 10,
        connection: Connection::Serial,
    }
}

/// The job id in a line such as "Queued abc123 on kitchen.".
pub fn queued_id(line: &str) -> String {
    line.split(' ')
        .nth(1)
        .expect("a job id after the first word")
        .to_string()
}
