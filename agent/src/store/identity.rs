use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use std::fmt;

/// What the agent must survive a restart with. The token is a credential, so it never reaches
/// `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct AgentIdentity {
    pub server_url: String,
    pub agent_id: String,
    pub agent_name: String,
    pub token: String,
    pub paired_at: DateTime<Utc>,
}

impl fmt::Debug for AgentIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentIdentity")
            .field("server_url", &self.server_url)
            .field("agent_id", &self.agent_id)
            .field("agent_name", &self.agent_name)
            .field("token", &"<redacted>")
            .field("paired_at", &self.paired_at)
            .finish()
    }
}

impl AgentIdentity {
    pub(crate) fn to_json(&self) -> String {
        json!({
            "server_url": self.server_url,
            "agent_id": self.agent_id,
            "agent_name": self.agent_name,
            "token": self.token,
            "paired_at": self.paired_at.to_rfc3339_opts(SecondsFormat::AutoSi, true),
        })
        .to_string()
    }

    /// Parses the file contents. The error names the problem and never echoes the contents.
    pub(crate) fn from_json(text: &str) -> Result<AgentIdentity, String> {
        let value: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON ({e})"))?;
        let field = |name: &str| -> Result<String, String> {
            match value.get(name) {
                Some(Value::String(s)) => Ok(s.clone()),
                _ => Err(format!("missing or invalid field {name}")),
            }
        };
        let paired_at = field("paired_at")?;
        let paired_at = DateTime::parse_from_rfc3339(&paired_at)
            .map_err(|_| "invalid field paired_at".to_string())?
            .with_timezone(&Utc);
        Ok(AgentIdentity {
            server_url: field("server_url")?,
            agent_id: field("agent_id")?,
            agent_name: field("agent_name")?,
            token: field("token")?,
            paired_at,
        })
    }
}
