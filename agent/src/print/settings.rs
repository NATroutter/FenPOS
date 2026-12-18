//! Settings the server may override in a `config.sync`, with what applies until it does.

use std::time::Duration;

/// Job retention and shutdown settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobSettings {
    /// How long a finished job stays readable before eviction.
    pub retention: Duration,
    /// Hard cap on retained records, evicting the oldest finished jobs first. Bounds memory when
    /// jobs arrive faster than retention expires.
    pub max_records: u32,
    /// How long shutdown waits for an in-flight print before failing it.
    pub shutdown_grace: Duration,
}

impl JobSettings {
    /// Used before the first `config.sync` arrives, and with a server too old to send them.
    ///
    /// Deliberately smaller than the server's defaults. An agent that has not been told what to
    /// keep should keep little: this is memory on a machine in a shop, and the server is the one
    /// with a disk and an operator looking at it.
    pub const DEFAULTS: JobSettings = JobSettings {
        retention: Duration::from_secs(10 * 60),
        max_records: 500,
        shutdown_grace: Duration::from_secs(10),
    };
}

/// Agent-side timing knobs, carried on the same frame as the job settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentSettings {
    /// How often device state is pushed even when nothing has changed.
    pub status_interval: Duration,
    /// How often expired job records are swept.
    pub eviction_interval: Duration,
    /// The idle poll interval older agents use. Read and validated so a server that sends it
    /// stays compatible, but nothing in this agent uses it: an idle queue wakes when work arrives.
    pub queue_poll: Duration,
}

impl AgentSettings {
    /// Used before the first `config.sync` arrives, and with a server too old to send them.
    ///
    /// These are the fixed values the agent used before they became configurable, so an install
    /// that never touches them sees no change.
    pub const DEFAULTS: AgentSettings = AgentSettings {
        status_interval: Duration::from_secs(30),
        eviction_interval: Duration::from_secs(60),
        queue_poll: Duration::from_millis(100),
    };
}
