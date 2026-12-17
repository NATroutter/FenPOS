//! One chunk written to a port and drained out of it, all within one deadline.
//!
//! A write counts only once its bytes have left the port. The kernel accepts a chunk into its
//! output queue long before the UART has sent it, so reporting success at that point would let a
//! printer unplugged a moment later lose the tail of a job that was recorded as printed. Waiting
//! for the queue to empty closes that gap, and the deadline keeps a printer that has stopped
//! asserting flow control from holding the device's worker forever.

use std::io;
use std::thread;
use std::time::{Duration, Instant};

/// How often the output queue is checked while it drains. Short next to the smallest write
/// timeout, long enough not to spin.
pub const DRAIN_POLL: Duration = Duration::from_millis(5);

/// What a bounded write needs from a port. None of the calls may block beyond what is asked.
pub trait OutputQueue {
    /// Hands bytes to the port without blocking. Fails with [`io::ErrorKind::WouldBlock`] when
    /// the port cannot take any right now.
    fn try_write(&mut self, buf: &[u8]) -> io::Result<usize>;

    /// Waits at most `timeout` for the port to take more bytes. Returning `Ok` does not promise
    /// that it will. A port that has hung up is an error.
    fn wait_writable(&mut self, timeout: Duration) -> io::Result<()>;

    /// Bytes accepted but not yet sent.
    fn queued(&mut self) -> io::Result<usize>;

    /// Drops every byte accepted but not yet sent.
    fn discard_queued(&mut self) -> io::Result<()>;
}

/// Writes `buf` and waits for it to leave the port, all within `timeout`.
///
/// Returns how many bytes were sent. Less than `buf.len()` means the deadline passed. The bytes
/// still queued at that point are discarded, so a printer that wakes up later does not print a
/// stale fragment in the middle of the next job, which also matches a port whose timed-out write
/// sends nothing further. Any error from the port means the device is lost and is returned as is.
pub fn write_within(
    port: &mut impl OutputQueue,
    buf: &[u8],
    timeout: Duration,
) -> io::Result<usize> {
    let deadline = Instant::now() + timeout;
    let mut accepted = 0;
    while accepted < buf.len() {
        match port.try_write(&buf[accepted..]) {
            Ok(0) => {}
            Ok(count) => {
                accepted += count.min(buf.len() - accepted);
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        port.wait_writable(deadline - now)?;
    }
    loop {
        let queued = port.queued()?;
        if queued == 0 {
            return Ok(accepted);
        }
        let now = Instant::now();
        if now >= deadline {
            port.discard_queued()?;
            return Ok(accepted.saturating_sub(queued));
        }
        thread::sleep(DRAIN_POLL.min(deadline - now));
    }
}
