//! Shuts the agent down cleanly.
//!
//! Better than ending the process: jobs being written get their grace period to finish, so the
//! process does not exit with a printer holding half a receipt.

use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;

pub(crate) struct Stop;

impl Command for Stop {
    fn name(&self) -> &str {
        "stop"
    }

    fn aliases(&self) -> &[&str] {
        &["exit", "quit"]
    }

    fn description(&self) -> &str {
        "Drain in-flight jobs and shut down"
    }

    fn run(&self, _args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        out.println("Stopping; draining in-flight jobs...");
        // The prompt is not drawn again, so the terminal is back in its ordinary mode when the
        // process exits. The shutdown itself runs on the agent's runtime, not on this thread.
        agent.stop_console();
        agent.request_shutdown();
        Ok(())
    }
}
