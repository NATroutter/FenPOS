//! Pairing from code to stored credential: the one implementation behind both the console command
//! and the environment variables, so there is no second path that could skip the scheme check,
//! forget to store, or store a different shape.

use crate::link::agent_info::AgentInfo;
use crate::pair::PairingError;
use crate::pair::client::{PairingClient, PairingGrant, normalise};
use crate::store::identity::AgentIdentity;
use crate::store::{IdentityStore, StoreError};
use chrono::Utc;
use std::sync::Arc;

pub struct PairingService {
    store: Arc<IdentityStore>,
    client: PairingClient,
    info: AgentInfo,
}

impl PairingService {
    /// A service that describes this machine as [`AgentInfo::detect`] finds it.
    pub fn new(store: Arc<IdentityStore>, client: PairingClient) -> PairingService {
        PairingService::with_info(store, client, AgentInfo::detect())
    }

    pub fn with_info(
        store: Arc<IdentityStore>,
        client: PairingClient,
        info: AgentInfo,
    ) -> PairingService {
        PairingService {
            store,
            client,
            info,
        }
    }

    /// Redeems a code and stores the resulting credential.
    ///
    /// Storing is part of pairing rather than a step after it. A grant that was issued but not
    /// stored is the worst outcome available: the server has marked the code used and the agent
    /// has nothing, so the message says so.
    pub async fn pair(&self, server_url: &str, code: &str) -> Result<AgentIdentity, PairingError> {
        let PairingGrant {
            agent_id,
            agent_name,
            token,
        } = self.client.redeem(server_url, code, &self.info).await?;

        let identity = AgentIdentity {
            server_url: normalise(server_url).to_string(),
            agent_id,
            agent_name,
            token,
            paired_at: Utc::now(),
        };

        self.store.save(&identity).map_err(|e| {
            PairingError::caused_by(
                format!(
                    "Paired with the server, but the credential could not be saved: {e}. The code has been used, so generate a new one after fixing this."
                ),
                e,
            )
        })?;
        Ok(identity)
    }

    /// Forgets this agent's credential. Returns whether one was stored.
    ///
    /// Local only. The server keeps its record until an operator unpairs there too, because an
    /// agent cannot be trusted to revoke its own access and the panel is where revocation is
    /// visible.
    pub fn unpair(&self) -> Result<bool, StoreError> {
        self.store.clear()
    }

    /// The stored identity, if this agent is paired.
    pub fn identity(&self) -> Option<AgentIdentity> {
        self.store.identity()
    }

    /// How this agent describes itself to the server.
    pub fn info(&self) -> &AgentInfo {
        &self.info
    }
}
