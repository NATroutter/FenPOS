//! Pairing: redeeming a one-time code from the panel for this agent's long-lived credential, from
//! the console or from the environment at startup.

pub mod client;
pub mod environment;
pub mod service;

use std::error::Error;
use std::fmt;

type Cause = Box<dyn Error + Send + Sync + 'static>;

/// A pairing attempt that did not produce a stored credential.
///
/// Every message is written for whoever is standing at the printer, because that is the only
/// person who can act on it. No message carries the pairing code or the token.
pub struct PairingError {
    message: String,
    cause: Option<Cause>,
}

impl PairingError {
    pub(crate) fn new(message: impl Into<String>) -> PairingError {
        PairingError {
            message: message.into(),
            cause: None,
        }
    }

    pub(crate) fn caused_by(message: impl Into<String>, cause: impl Into<Cause>) -> PairingError {
        PairingError {
            message: message.into(),
            cause: Some(cause.into()),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for PairingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Written by hand so the output is exactly the message and the cause's own text, both of which
/// are kept free of the code and the token.
impl fmt::Debug for PairingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("PairingError");
        out.field("message", &self.message);
        if let Some(cause) = &self.cause {
            out.field("cause", &cause.to_string());
        }
        out.finish()
    }
}

impl Error for PairingError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.cause
            .as_deref()
            .map(|cause| cause as &(dyn Error + 'static))
    }
}
