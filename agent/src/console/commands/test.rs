//! Prints a page that exercises the device's configuration.
//!
//! The page is the same one the panel can ask for over the link, so the two produce identical
//! paper and one can be compared against the other.

use super::resolve_device;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;
use crate::print::service::SubmitError;
use crate::print::{images, test_page};

pub(crate) struct Test;

impl Command for Test {
    fn name(&self) -> &str {
        "test"
    }

    fn description(&self) -> &str {
        "Print a page exercising width, styles and codepage"
    }

    fn usage(&self) -> &str {
        "test <device>"
    }

    fn completes_device(&self) -> bool {
        true
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let Some(device) = resolve_device(self, args, agent, out) else {
            return Ok(());
        };
        // One resolver for both the page and its compile, so the page never writes an image tag
        // the compile then fails to find.
        let images = images::for_device(&device, &agent.registry().synced());
        let body = test_page::body_for(&device, &images);
        match agent.print_service().submit(&device, &body, &images) {
            Ok(job) => out.println(&format!(
                "Queued test page {} on {}.",
                job.id(),
                device.name
            )),
            Err(SubmitError::NoQueue(e)) => return Err(e.to_string()),
            Err(e) => out.println(&format!("Test page rejected ({}): {e}", e.code())),
        }
        Ok(())
    }
}
