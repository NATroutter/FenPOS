//! Forgets this agent's credential and drops the link.
//!
//! Local only, and the wording says so. Clearing the credential here stops this agent connecting,
//! but the server keeps its record until an operator unpairs there too. That is the right split:
//! an agent cannot be trusted to revoke its own access, and revocation needs to be visible where
//! someone is looking.

use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;
use crate::print::settings::{AgentSettings, JobSettings};

pub(crate) struct Unpair;

impl Command for Unpair {
    fn name(&self) -> &str {
        "unpair"
    }

    fn description(&self) -> &str {
        "Forget this agent's credential and disconnect"
    }

    fn run(&self, _args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let identity = agent.pairing().identity();
        match agent.pairing().unpair() {
            Ok(true) => {}
            Ok(false) => {
                out.println("This agent is not paired.");
                return Ok(());
            }
            Err(e) => {
                out.println(&format!("Could not clear the stored credential: {e}"));
                return Ok(());
            }
        }

        agent.link().stop("unpaired at the agent console");
        // Through the same path a config.sync takes, so the ports close and the queues drain
        // exactly as they would if the server had removed every device. Job and agent settings
        // return to their defaults too: with no server left to push them, this agent is
        // unconfigured again, as it was before its first config.sync.
        agent.apply_config(Vec::new(), JobSettings::DEFAULTS, AgentSettings::DEFAULTS);

        out.println(&format!(
            "Unpaired from {}.",
            identity
                .map(|identity| identity.server_url)
                .unwrap_or_default()
        ));
        out.println("The server still lists this agent; remove it there too, under Agents.");
        Ok(())
    }
}
