//! The queue between [`FrameSender::send`](super::FrameSender::send) and the socket writer.
//!
//! Bounded by the encoded bytes waiting rather than by how many frames wait. A frame count says
//! nothing about memory: sixty-four maximum frames is 16 MiB while a thousand status reports is a
//! few hundred kilobytes, and the bound exists to keep a stalled socket from growing this process
//! without limit. Counting bytes keeps that guarantee and stops a burst of small frames from being
//! refused while the queue is nearly empty.
//!
//! Sending never waits. A frame that would pass the limit is refused and the caller decides what to
//! do about it, which for the link is to log it and move on.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// Most encoded frame text, in UTF-8 bytes, that may wait to be written.
pub const MAX_OUTBOUND_BYTES: usize = 4 * 1024 * 1024;

/// Why a frame was not queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboundError {
    /// Taking the frame would pass the byte limit.
    Full,
    /// The writer is gone, so nothing will ever send this.
    Closed,
}

/// The sending half. Cheap to clone.
#[derive(Clone)]
pub struct OutboundSender {
    queue: mpsc::UnboundedSender<(Message, usize)>,
    waiting: Arc<AtomicUsize>,
    limit: usize,
}

/// The receiving half, owned by the writer.
pub struct OutboundReceiver {
    queue: mpsc::UnboundedReceiver<(Message, usize)>,
    waiting: Arc<AtomicUsize>,
}

/// A queue that holds at most `limit_bytes` of frame text.
pub fn channel(limit_bytes: usize) -> (OutboundSender, OutboundReceiver) {
    let (tx, rx) = mpsc::unbounded_channel();
    let waiting = Arc::new(AtomicUsize::new(0));
    (
        OutboundSender {
            queue: tx,
            waiting: waiting.clone(),
            limit: limit_bytes,
        },
        OutboundReceiver { queue: rx, waiting },
    )
}

impl OutboundSender {
    /// Queues one text frame without waiting.
    pub fn try_send(&self, text: String) -> Result<(), OutboundError> {
        if self.queue.is_closed() {
            return Err(OutboundError::Closed);
        }
        let size = text.len();
        // Reserved in one atomic step so two threads cannot each see room for a frame that only
        // fits once.
        let mut current = self.waiting.load(Ordering::Acquire);
        loop {
            let total = match current.checked_add(size) {
                Some(total) if total <= self.limit => total,
                _ => return Err(OutboundError::Full),
            };
            match self.waiting.compare_exchange_weak(
                current,
                total,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
        if self.queue.send((Message::text(text), size)).is_err() {
            self.waiting.fetch_sub(size, Ordering::AcqRel);
            return Err(OutboundError::Closed);
        }
        Ok(())
    }
}

impl OutboundReceiver {
    /// The oldest queued frame, waiting for one. `None` once every sender is gone and the queue is
    /// empty. The frame's bytes stop counting against the limit as it is handed out.
    pub async fn recv(&mut self) -> Option<Message> {
        let (message, size) = self.queue.recv().await?;
        self.waiting.fetch_sub(size, Ordering::AcqRel);
        Some(message)
    }

    /// The oldest queued frame if there is one right now.
    pub fn try_recv(&mut self) -> Option<Message> {
        let (message, size) = self.queue.try_recv().ok()?;
        self.waiting.fetch_sub(size, Ordering::AcqRel);
        Some(message)
    }
}
