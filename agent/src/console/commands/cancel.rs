//! Withdraws a job that has not started printing.
//!
//! Succeeds only for a queued job. Once bytes are going down the wire the paper is already moving,
//! and reporting success would be a lie.

use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;

pub(crate) struct Cancel;

impl Command for Cancel {
    fn name(&self) -> &str {
        "cancel"
    }

    fn description(&self) -> &str {
        "Cancel a queued job"
    }

    fn usage(&self) -> &str {
        "cancel <id>"
    }

    fn complete(&self, args: &[&str], agent: &Agent) -> Vec<String> {
        if !args.is_empty() {
            return Vec::new();
        }
        agent
            .print_service()
            .jobs()
            .all()
            .iter()
            .filter(|job| !job.is_terminal())
            .map(|job| job.id().to_string())
            .collect()
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let Some(id) = args.first() else {
            out.println(&format!("Usage: {}", self.usage()));
            return Ok(());
        };
        let Some(job) = agent.print_service().jobs().find(id) else {
            out.println(&format!("No job '{id}'."));
            return Ok(());
        };

        if job.cancel() {
            out.println(&format!("Cancelled {}.", job.id()));
        } else {
            out.println(&format!(
                "Cannot cancel {}; it is already {}.",
                job.id(),
                job.state().wire().to_lowercase()
            ));
        }
        Ok(())
    }
}
