//! Writes a line to this agent's own log and forwards it to the server.
//!
//! Both, always, and in that order. The local log is the record that survives the link being
//! down, which is exactly when something interesting is usually happening. The forwarded copy is
//! what puts it in front of an operator who is not standing next to the machine.
//!
//! Forwarding is best effort. A line that cannot be sent is dropped rather than buffered: an
//! agent whose link is down has better uses for its memory than holding log text, and the lines
//! that matter operationally are already reflected in job state and status reports, both of
//! which are made whole again on the next connection.
//!
//! Not every local log line comes through here. Only what an operator watching the panel would
//! act on is forwarded, because a log they cannot filter is a log they stop reading.

use std::fmt;
use std::sync::Arc;

use chrono::{SecondsFormat, Utc};

use super::FrameSender;
use super::frames::{AgentFrame, LogLine};
use crate::enums::LogLevel;
use crate::logging::{self, Reporter};
use crate::util::utf16;

/// Longest forwarded message, in UTF-16 units. The server refuses a longer one outright, so a
/// long message is cut to fit rather than lost. The local log keeps it whole.
pub const MAX_MESSAGE_UNITS: usize = 1000;

/// The local log plus the link to forward over. Cheap to clone: clones share the link.
#[derive(Clone)]
pub struct AgentLog {
    sender: Arc<dyn FrameSender>,
}

impl AgentLog {
    pub fn new(sender: Arc<dyn FrameSender>) -> AgentLog {
        AgentLog { sender }
    }

    /// Records something ordinary. `device` is the device it concerns, if any.
    pub fn info(&self, device: Option<&str>, message: &str) {
        logging::info(message);
        self.forward(LogLevel::Info, device, message);
    }

    /// Records something that went wrong without stopping the agent.
    pub fn warn(&self, device: Option<&str>, message: &str) {
        logging::warn(message);
        self.forward(LogLevel::Warn, device, message);
    }

    /// Records a failure.
    pub fn error(&self, device: Option<&str>, message: &str) {
        logging::error(message);
        self.forward(LogLevel::Error, device, message);
    }

    /// A reporter for components that take one, routing each level to the matching method.
    ///
    /// A debug line is logged locally only: it is not something an operator would act on.
    pub fn reporter(&self) -> Reporter {
        let log = self.clone();
        Arc::new(move |level, device, message| match level {
            LogLevel::Debug => logging::debug(message),
            LogLevel::Info => log.info(device, message),
            LogLevel::Warn => log.warn(device, message),
            LogLevel::Error => log.error(device, message),
        })
    }

    fn forward(&self, level: LogLevel, device: Option<&str>, message: &str) {
        // The server refuses a log frame with an empty message.
        if message.is_empty() {
            return;
        }
        // Whether the link took it does not matter here: the line is already in the local log.
        let _ = self.sender.send(AgentFrame::Log(LogLine {
            level,
            message: utf16::truncate(message, MAX_MESSAGE_UNITS).to_string(),
            device: device.map(str::to_string),
            at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        }));
    }
}

impl fmt::Debug for AgentLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentLog").finish_non_exhaustive()
    }
}
