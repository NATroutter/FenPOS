//! The WebSocket link to the server: the frames it carries and the codec that reads and writes
//! them.

pub mod agent_info;
pub mod codec;
pub mod frames;
mod instant;

pub use codec::ProtocolError;
