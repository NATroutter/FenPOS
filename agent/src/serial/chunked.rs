//! Writes a payload in bounded pieces, so a port's write timeout applies to one piece at a time
//! rather than to the whole job.

use std::error::Error;
use std::fmt;
use std::io;

use crate::device::settings::SerialSettings;
use crate::enums::Parity;

/// The size of one piece when nothing better is known. On Linux the write timeout measures inactivity, so the size does not
/// limit how slow a link can be. On Windows the port's timeout covers one piece as a whole, and
/// at 9600 baud this many bytes take about 4.3 seconds to send.
pub const CHUNK_BYTES: usize = 4096;

const MIN_CHUNK_BYTES: usize = 64;

/// The piece size for a serial port: as many bytes as the link carries in half the write timeout,
/// so a healthy chunk finishes well inside the timeout that bounds it as a whole. A byte on the
/// wire is a start bit, the data bits, an optional parity bit and the stop bits. The result stays
/// between 64 and 4096 bytes, so a very slow link still makes progress and a fast one does not
/// hand the driver more than it can queue.
pub fn chunk_bytes_for(settings: &SerialSettings) -> usize {
    let parity_bits = u64::from(settings.parity != Parity::None);
    let bits = 1 + u64::from(settings.data_bits) + parity_bits + u64::from(settings.stop_bits);
    let bytes =
        u64::from(settings.baud_rate) * u64::from(settings.write_timeout_ms) / (2000 * bits);
    usize::try_from(bytes)
        .unwrap_or(CHUNK_BYTES)
        .clamp(MIN_CHUNK_BYTES, CHUNK_BYTES)
}

/// The device stopped accepting data for a reason other than a timeout, which means it is gone.
#[derive(Debug)]
pub struct ChunkError {
    /// Bytes delivered before the failure.
    pub written: usize,
    pub source: io::Error,
}

impl fmt::Display for ChunkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the device stopped accepting data after {} bytes: {}",
            self.written, self.source
        )
    }
}

impl Error for ChunkError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// Writes `data` through `write` in chunks of at most `chunk` bytes.
///
/// Returns the total delivered. Less than `data.len()` means a chunk timed out: either `write`
/// accepted fewer bytes than offered, or it failed with [`io::ErrorKind::TimedOut`], which is how
/// a port reports a timeout that accepted nothing. Nothing more is written after a short chunk,
/// because the rest of the stream would land after a gap the printer may already have acted on.
/// An interrupted call is retried. Any other error means the device is lost and comes back as a
/// [`ChunkError`].
pub fn write_all(
    mut write: impl FnMut(&[u8]) -> io::Result<usize>,
    data: &[u8],
    chunk: usize,
) -> Result<usize, ChunkError> {
    let mut offset = 0;
    while offset < data.len() {
        let end = data.len().min(offset + chunk.max(1));
        let piece = &data[offset..end];
        match write(piece) {
            Ok(accepted) => {
                let accepted = accepted.min(piece.len());
                offset += accepted;
                if accepted != piece.len() {
                    return Ok(offset);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(offset),
            Err(source) => {
                return Err(ChunkError {
                    written: offset,
                    source,
                });
            }
        }
    }
    Ok(offset)
}
