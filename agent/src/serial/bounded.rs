//! One chunk written to a port and drained out of it, failing only once it stops making progress.
//!
//! A write counts only once its bytes have left the port. The kernel accepts a chunk into its
//! output queue long before the UART has sent it, so reporting success at that point would let a
//! printer unplugged a moment later lose the tail of a job that was recorded as printed. Waiting
//! for the queue to empty closes that gap.
//!
//! The timeout measures inactivity, not the whole chunk. A slow link is still a healthy one: at
//! 2400 baud one chunk takes about 17 seconds to send, so a bound on the total would fail every
//! long job on a slow printer. What must be caught is a printer that has stopped taking data,
//! for example one holding flow control, and that shows as a port that neither accepts bytes nor
//! empties its queue for the whole timeout.

use std::io;
use std::thread;
use std::time::{Duration, Instant};

/// How often the output queue is checked while the write waits. Short next to the smallest write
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

    /// Bytes accepted but not yet sent. A port with no output queue to count, such as a USB
    /// printer node on Linux, returns 1 while a transfer is in flight and 0 once it is done.
    fn queued(&mut self) -> io::Result<usize>;

    /// Drops every byte accepted but not yet sent.
    fn discard_queued(&mut self) -> io::Result<()>;
}

/// Writes `buf` and waits for it to leave the port, failing once `timeout` passes with no
/// progress.
///
/// Progress is the port accepting bytes or its output queue getting shorter. Either one starts
/// the timeout again, so a slow but steady printer always finishes.
///
/// Returns how many bytes were sent. Less than `buf.len()` means the port made no progress for a
/// whole timeout. The bytes still queued at that point are discarded, so a printer that wakes up
/// later does not print a stale fragment in the middle of the next job, which also matches a
/// port whose timed-out write sends nothing further. Any error from the port means the device is
/// lost and is returned as is.
pub fn write_within(
    port: &mut impl OutputQueue,
    buf: &[u8],
    timeout: Duration,
) -> io::Result<usize> {
    let mut last_progress = Instant::now();
    let mut last_queued: Option<usize> = None;
    let mut accepted = 0;
    let mut just_waited = false;
    loop {
        if accepted < buf.len() {
            match port.try_write(&buf[accepted..]) {
                Ok(0) => {}
                Ok(count) => {
                    accepted += count.min(buf.len() - accepted);
                    last_progress = Instant::now();
                    just_waited = false;
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // A port can report itself writable and still refuse the write, as a printer
                    // out of paper does. Waiting for writability returns at once then, so pause
                    // here instead of retrying in a tight loop.
                    if just_waited {
                        thread::sleep(DRAIN_POLL.min(
                            (last_progress + timeout).saturating_duration_since(Instant::now()),
                        ));
                    }
                }
                Err(e) => return Err(e),
            }
        }

        let queued = port.queued()?;
        if accepted == buf.len() && queued == 0 {
            return Ok(accepted);
        }
        let now = Instant::now();
        if last_queued.is_some_and(|before| queued < before) {
            last_progress = now;
        }
        last_queued = Some(queued);

        let deadline = last_progress + timeout;
        if now >= deadline {
            port.discard_queued()?;
            return Ok(accepted.saturating_sub(queued));
        }
        let wait = DRAIN_POLL.min(deadline - now);
        if accepted < buf.len() {
            port.wait_writable(wait)?;
            just_waited = true;
        } else {
            thread::sleep(wait);
        }
    }
}
