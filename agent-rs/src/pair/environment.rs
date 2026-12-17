//! Pairs from the environment on first boot, which is how a container gets its credential.
//!
//! The operator is already editing the compose file for the device mapping, so two more lines
//! cost nothing:
//!
//! ```yaml
//! environment:
//!   FENPOS_SERVER: https://fenpos.example.com
//!   FENPOS_PAIR_CODE: AG7K-2M9P-X4TR
//! ```
//!
//! Leaving the code in the file afterwards is harmless: it is single use and consumed at
//! redemption.
//!
//! Nothing here ever stops the process. An agent that exits on a missing or expired code just
//! restart-loops in Docker and buries the reason in repeated startup logs. It reports what to do
//! and carries on with no devices instead, a state an operator can see in the panel and fix.

use crate::diagnostics;
use crate::logging;
use crate::pair::service::PairingService;
use crate::store::identity::AgentIdentity;
use crate::util::text::{is_blank, safe, trim_controls};

/// Environment variable naming the server to pair with.
pub const SERVER_VARIABLE: &str = "FENPOS_SERVER";

/// Environment variable carrying the single-use pairing code.
pub const CODE_VARIABLE: &str = "FENPOS_PAIR_CODE";

/// Decides what to do about pairing on this boot, and reports it. Returns the identity this agent
/// should connect with, or `None` when it has none.
///
/// A stored identity always wins, whatever server and code the environment names.
pub async fn resolve(
    env: &(dyn Fn(&str) -> Option<String> + Sync),
    service: &PairingService,
) -> Option<AgentIdentity> {
    let server = value(env, SERVER_VARIABLE);
    let code = value(env, CODE_VARIABLE);
    let debug = diagnostics::debug_enabled(env(diagnostics::VARIABLE).as_deref());

    if let Some(stored) = service.identity() {
        if code.is_some() {
            // Said out loud, because silence would look exactly like a successful re-pair to an
            // operator who changed the code expecting it to take effect.
            logging::info(&format!(
                "Already paired as '{}'; ignoring {CODE_VARIABLE}. Run 'unpair' first to pair with a different server.",
                safe(&stored.agent_name)
            ));
        }
        return Some(stored);
    }

    let (Some(server), Some(code)) = (server, code) else {
        logging::warn(&format!(
            "Not paired, and no pairing details in the environment. Set {SERVER_VARIABLE} and {CODE_VARIABLE} and restart, or run 'pair <server-url> <code>' on this console. Generate a code in the panel under Agents."
        ));
        return None;
    };

    match service.pair(&server, &code).await {
        Ok(identity) => {
            logging::info(&format!(
                "Paired as '{}' to {}",
                safe(&identity.agent_name),
                safe(&identity.server_url)
            ));
            Some(identity)
        }
        Err(e) => {
            logging::error(&format!(
                "Pairing from the environment failed: {}",
                diagnostics::describe(&e, debug)
            ));
            None
        }
    }
}

/// Reads a variable, treating blank as absent so an empty compose value is not a code.
fn value(env: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    env(name)
        .filter(|raw| !is_blank(raw))
        .map(|raw| trim_controls(&raw).to_string())
}
