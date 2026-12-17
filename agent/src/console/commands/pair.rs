//! Claims this agent for a server, using a code generated in the panel.
//!
//! The route for bare metal, for pairing again and for recovery. Containers usually pair from the
//! environment instead, and both go through the same pairing service, so there is no second path
//! that could skip the scheme check or forget to store the credential.
//!
//! Neither the code nor the token is ever printed.

use super::wait_for;
use crate::agent::Agent;
use crate::console::Command;
use crate::console::output::ConsoleOutput;
use crate::util::text::safe;

pub(crate) struct Pair;

impl Command for Pair {
    fn name(&self) -> &str {
        "pair"
    }

    fn description(&self) -> &str {
        "Claim this agent for a server using a code from the panel"
    }

    fn usage(&self) -> &str {
        "pair <server-url> <code>"
    }

    fn run(&self, args: &[&str], agent: &Agent, out: &ConsoleOutput) -> Result<(), String> {
        let [server_url, code, ..] = args else {
            out.println(&format!("Usage: {}", self.usage()));
            out.println("Generate a code in the panel under Agents, then run for example:");
            out.println("  pair https://fenpos.example.com AG7K-2M9P-X4TR");
            return Ok(());
        };

        if let Some(existing) = agent.pairing().identity() {
            // Refused rather than silently replaced. Pairing again discards a working credential,
            // and a code is single use, so getting this wrong costs a trip back to the panel.
            out.println(&format!(
                "Already paired as '{}' to {}.",
                safe(&existing.agent_name),
                existing.server_url
            ));
            out.println("Run 'unpair' first if you mean to pair with a different server.");
            return Ok(());
        }

        match wait_for(agent, agent.pairing().pair(server_url, code)) {
            Ok(identity) => {
                out.println(&format!(
                    "Paired as '{}' to {}.",
                    safe(&identity.agent_name),
                    identity.server_url
                ));
                agent.link().start();
                out.println("Connecting; run 'link' to see the connection state.");
            }
            Err(e) => out.println(e.message()),
        }
        Ok(())
    }
}
