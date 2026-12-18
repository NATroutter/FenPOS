//! Cancels everything waiting for a device, typically after clearing a jam.

use super::resolve_device;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;

pub(crate) struct Clear;

impl Command for Clear {
    fn name(&self) -> &str {
        "clear"
    }

    fn description(&self) -> &str {
        "Cancel every queued job for a device"
    }

    fn usage(&self) -> &str {
        "clear <device>"
    }

    fn completes_device(&self) -> bool {
        true
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let Some(device) = resolve_device(self, args, agent, out) else {
            return Ok(());
        };
        let cancelled = agent
            .print_service()
            .queue(&device.name)
            .map_err(|e| e.to_string())?
            .clear();
        out.println(&format!(
            "Cancelled {cancelled} queued job(s) for {}.",
            device.name
        ));
        Ok(())
    }
}
