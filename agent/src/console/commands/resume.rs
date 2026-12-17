//! Resumes a paused device.

use super::resolve_device;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;

pub(crate) struct Resume;

impl Command for Resume {
    fn name(&self) -> &str {
        "resume"
    }

    fn description(&self) -> &str {
        "Resume a paused device"
    }

    fn usage(&self) -> &str {
        "resume <device>"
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
        queue.resume();
        out.println(&format!(
            "{} resumed; {} job(s) will now print.",
            device.name,
            queue.depth()
        ));
        Ok(())
    }
}
