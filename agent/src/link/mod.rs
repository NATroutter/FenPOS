//! The WebSocket link to the server: the frames it carries and the codec that reads and writes
//! them, the pacing of reconnects and raw writes, the forwarded log, the renderer for dispatched
//! jobs and the dispatcher that acts on every frame.

pub mod agent_info;
pub mod agent_log;
pub mod backoff;
pub mod client;
pub mod codec;
pub mod dispatcher;
pub mod frames;
mod instant;
pub mod ir;
pub mod outbound;
pub mod raw_limit;

pub use codec::ProtocolError;

use frames::AgentFrame;

/// Sends a frame to the server, if the link is up.
///
/// Narrower than the link client on purpose. What reports job state has no business starting,
/// stopping or inspecting the connection, and expressing that in the type means the reporting
/// path can be exercised without a socket.
///
/// Called from print workers, the frame worker and logging paths, so an implementation must not
/// block on the network or panic: it hands the frame off and returns.
pub trait FrameSender: Send + Sync {
    /// Hands `frame` to the socket and returns whether it was taken. False when nothing is
    /// connected, in which case the frame is dropped.
    fn send(&self, frame: AgentFrame) -> bool;
}

/// A sender that drops everything, for an agent with no link yet.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoLink;

impl FrameSender for NoLink {
    fn send(&self, _frame: AgentFrame) -> bool {
        false
    }
}
