//! The deadline and cancel rules for a write that the system carries out in the background.
//!
//! An overlapped write returns at once and finishes later, so the caller decides how long to wait.
//! The rules live here, apart from the system calls, so they are tested with a scripted device.
//! A write counts only once the system reports it finished, which for a USB printer means the
//! device took the transfer. One that is still going at the deadline is cancelled, and the cancel
//! is always followed by a blocking collect, because until then the system may still be reading
//! the buffer. When even that collect fails, the write is abandoned and its memory never freed.

use std::io;
use std::time::Duration;

/// How a started write ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finished {
    /// The write ended having moved this many bytes.
    Bytes(usize),
    /// The write was cancelled before it moved anything.
    Aborted,
}

/// A write the system carries out in the background.
pub trait OverlappedWrite {
    /// Starts writing `buf`. The write may finish before this returns.
    fn start(&mut self, buf: &[u8]) -> io::Result<()>;

    /// Waits at most `timeout` for the write to finish. `Ok(true)` means it did.
    fn wait(&mut self, timeout: Duration) -> io::Result<bool>;

    /// Asks the system to stop the write. It is harmless when the write has already finished.
    fn cancel(&mut self);

    /// Collects the outcome. With `block`, waits until the write has really ended, which after a
    /// cancel is prompt.
    fn finish(&mut self, block: bool) -> io::Result<Finished>;

    /// Gives up on a write that may still be running because nothing could wait for it to end.
    /// Everything the system may still touch, the data and the `OVERLAPPED`, must stay allocated
    /// for good.
    fn abandon(&mut self);
}

/// Writes `buf` through `op`, giving the write `timeout` to finish.
///
/// Returns how many bytes the device took. A write that is still running at the deadline is
/// cancelled, and the bytes it had moved by then are returned. One that moved none fails with
/// [`io::ErrorKind::TimedOut`]. Any other failure means the device is lost and is returned as is.
pub fn write_with_deadline(
    op: &mut impl OverlappedWrite,
    buf: &[u8],
    timeout: Duration,
) -> io::Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    op.start(buf)?;
    match op.wait(timeout) {
        Ok(true) => match op.finish(false)? {
            Finished::Bytes(count) => Ok(count),
            Finished::Aborted => Err(timed_out()),
        },
        Ok(false) => {
            op.cancel();
            match op.finish(true) {
                Ok(Finished::Bytes(count)) if count > 0 => Ok(count),
                Ok(Finished::Bytes(_) | Finished::Aborted) => Err(timed_out()),
                Err(error) => {
                    op.abandon();
                    Err(error)
                }
            }
        }
        Err(error) => {
            op.cancel();
            // A collect that fails too leaves no way to know the write has ended.
            if op.finish(true).is_err() {
                op.abandon();
            }
            Err(error)
        }
    }
}

fn timed_out() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "the printer did not take the data in time",
    )
}
