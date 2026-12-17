//! Prints one line through the complete pipeline, markup included.
//!
//! Compiles and queues rather than writing to the port directly, so it takes the same path a
//! dispatched job takes, markup errors and codepage rejections included.

use super::resolve_device;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;
use crate::print::images;
use crate::print::service::SubmitError;

pub(crate) struct Print;

impl Command for Print {
    fn name(&self) -> &str {
        "print"
    }

    fn description(&self) -> &str {
        "Print one line of text, markup allowed"
    }

    fn usage(&self) -> &str {
        "print <device> <text...>"
    }

    fn completes_device(&self) -> bool {
        true
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        if args.len() < 2 {
            out.println(&format!("Usage: {}", self.usage()));
            return Ok(());
        }
        let Some(device) = resolve_device(self, args, agent, out) else {
            return Ok(());
        };

        // Built by the JSON encoder rather than by hand, so a quote or a backslash in the text
        // stays part of the text.
        let body = serde_json::json!({ "data": args[1..].join(" ") }).to_string();
        let images = images::for_device(&device, &agent.registry().synced());
        match agent.print_service().submit(&device, &body, &images) {
            Ok(job) => out.println(&format!("Queued {} on {}.", job.id(), device.name)),
            Err(SubmitError::NoQueue(e)) => return Err(e.to_string()),
            Err(e) => out.println(&format!("Rejected ({}): {e}", e.code())),
        }
        Ok(())
    }
}
