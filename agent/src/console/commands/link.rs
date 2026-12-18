//! Shows whether this agent is talking to its server, and if not, what it is doing about it.
//!
//! The first thing to run when jobs are not arriving. It tells apart the states that look the
//! same from the panel: never paired, paired but unreachable, connected but idle.

use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;
use crate::link::client::LinkState;

pub(crate) struct Link;

impl Command for Link {
    fn name(&self) -> &str {
        "link"
    }

    fn description(&self) -> &str {
        "Show the connection to the server"
    }

    fn run(&self, _args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let link = agent.link();
        let state = link.state();
        out.println(&format!("Link:   {}", state.label()));
        out.println(&format!(
            "Server: {}",
            link.server_url().unwrap_or_else(|| "-".to_string())
        ));

        match state {
            LinkState::Unpaired => out.println(
                "Run 'pair <server-url> <code>' with a code from the panel, under Agents.",
            ),
            LinkState::Connecting => {
                let failures = link.failed_attempts();
                if failures == 0 {
                    out.println("Dialling.");
                } else {
                    out.println(&format!(
                        "{failures} attempt(s) have failed; retrying with a growing delay."
                    ));
                }
            }
            LinkState::Connected => out.println("Devices and jobs arrive over this connection."),
            LinkState::Idle => out.println("Paired, but the link has not been started."),
            LinkState::Stopped => {
                out.println("Stopped. The agent is shutting down or was unpaired.")
            }
        }
        Ok(())
    }
}
