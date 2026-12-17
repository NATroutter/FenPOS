//! The seam between the print queue and the hardware.
//!
//! The queue depends on this trait rather than on a serial handler, so queue behaviour
//! (ordering, capacity, failure handling, timeouts) can be tested end to end against a fake with
//! no port attached, on any machine, deterministically. Nothing here is specific to a serial
//! line, so another kind of printer connection can implement it too.

use std::error::Error;
use std::fmt;

use crate::enums::ConnectionStatus;

/// A payload could not be delivered to a device.
///
/// A partial write is a failure rather than a warning: half an ESC/POS stream can leave the
/// printer mid-command, so the job is reported failed and the operator can decide whether to
/// reprint.
#[derive(Debug)]
pub struct PrinterWriteError {
    message: String,
    source: Option<Box<dyn Error + Send + Sync>>,
}

impl PrinterWriteError {
    /// `message` says what went wrong, including the device name. It becomes the job's failure
    /// reason, so it is written for the operator.
    pub fn new(message: impl Into<String>) -> PrinterWriteError {
        PrinterWriteError {
            message: message.into(),
            source: None,
        }
    }

    /// Like [`PrinterWriteError::new`], keeping the underlying failure for diagnosis.
    pub fn with_source(
        message: impl Into<String>,
        source: impl Error + Send + Sync + 'static,
    ) -> PrinterWriteError {
        PrinterWriteError {
            message: message.into(),
            source: Some(Box::new(source)),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for PrinterWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for PrinterWriteError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source
            .as_deref()
            .map(|source| source as &(dyn Error + 'static))
    }
}

/// A destination that accepts a rendered ESC/POS payload.
pub trait PrinterPort: Send + Sync {
    /// The configured device name, for logging and job records.
    fn device_name(&self) -> &str;

    /// The current connection state.
    fn status(&self) -> ConnectionStatus;

    /// Whether the port can accept a write right now.
    fn is_open(&self) -> bool {
        self.status().is_usable()
    }

    /// Writes a complete payload to the device.
    ///
    /// Must not return until the bytes have been handed to the device or the attempt has failed:
    /// the queue treats `Ok` as proof the job printed. Fails if the port is closed, the write
    /// times out, or fewer bytes are accepted than were offered.
    fn write(&self, payload: &[u8]) -> Result<(), PrinterWriteError>;
}
