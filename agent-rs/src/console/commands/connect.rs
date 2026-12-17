//! Opens a device's serial port by hand.

use super::resolve_device;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;
use crate::serial::port::PrinterPort;

pub(crate) struct Connect;

impl Command for Connect {
    fn name(&self) -> &str {
        "connect"
    }

    fn description(&self) -> &str {
        "Open a device's serial port"
    }

    fn usage(&self) -> &str {
        "connect <device>"
    }

    fn completes_device(&self) -> bool {
        true
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let Some(device) = resolve_device(self, args, agent, out) else {
            return Ok(());
        };
        if let Some(handler) = agent.connections().handler(&device.name) {
            handler.connect();
            out.println(&format!("{}: {}", device.name, handler.status().label()));
        }
        Ok(())
    }
}
