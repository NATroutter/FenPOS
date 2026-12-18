//! Closes a device's serial port by hand.
//!
//! Waits for any write in progress to finish, so the printer is never left holding half an
//! ESC/POS command.

use super::resolve_device;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;
use crate::serial::port::PrinterPort;

pub(crate) struct Disconnect;

impl Command for Disconnect {
    fn name(&self) -> &str {
        "disconnect"
    }

    fn description(&self) -> &str {
        "Close a device's serial port"
    }

    fn usage(&self) -> &str {
        "disconnect <device>"
    }

    fn completes_device(&self) -> bool {
        true
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let Some(device) = resolve_device(self, args, agent, out) else {
            return Ok(());
        };
        if let Some(handler) = agent.connections().handler(&device.name) {
            handler.disconnect();
            out.println(&format!("{}: {}", device.name, handler.status().label()));
        }
        Ok(())
    }
}
