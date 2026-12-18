//! Turning a console request into a payload, and the images and test page that path uses, plus
//! the job records and per-device queues every job passes through.
//!
//! Jobs arriving over the link skip the compiler: the server compiles those. The compiler serves
//! the console, where a job is composed locally and no server is in the path. Both paths meet in
//! the print service, which records the job and queues it for its device.

pub mod bundled;
pub mod compiler;
pub mod images;
pub mod job;
pub mod queue;
pub mod service;
pub mod settings;
pub mod store;
pub mod synced;
pub mod test_page;

/// A print request that has been fully validated, encoded and rendered.
///
/// Producing this before a job is queued is what keeps the queue simple: a job that reaches it
/// can only fail for hardware reasons, never because of its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledJob {
    /// The complete ESC/POS byte stream to write to the device.
    pub payload: Vec<u8>,
    /// Text lines after wrapping, reported in the job record.
    pub lines: u32,
}

impl CompiledJob {
    /// The payload size in bytes.
    pub fn bytes(&self) -> usize {
        self.payload.len()
    }
}
