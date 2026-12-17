//! Stops a device printing without discarding what is already queued.
//!
//! New work is refused while paused, so whoever sends it learns at once rather than having it
//! pile up silently behind a jam.

use super::resolve_device;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;

pub(crate) struct Pause;

impl Command for Pause {
    fn name(&self) -> &str {
        "pause"
    }

    fn description(&self) -> &str {
        "Stop a device printing, keeping its queue"
    }

    fn usage(&self) -> &str {
        "pause <device>"
    }

    fn completes_device(&self) -> bool {
        true
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let Some(device) = resolve_device(self, args, agent, out) else {
            return Ok(());
        };
        let queue = agent
            .print_service()
            .queue(&device.name)
            .map_err(|e| e.to_string())?;
        queue.pause();
        out.println(&format!(
            "{} paused; {} job(s) still queued. New requests will be refused until 'resume'.",
            device.name,
            queue.depth()
        ));
        Ok(())
    }
}
