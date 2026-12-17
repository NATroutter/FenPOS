//! Writes a payload in bounded pieces, so a port's write timeout applies to one piece at a time
//! rather than to the whole job.

use std::error::Error;
use std::fmt;
use std::io;

/// The size of one piece. On Linux the write timeout measures inactivity, so the size does not
/// limit how slow a link can be. On Windows the port's timeout covers one piece as a whole, and
/// at 9600 baud this many bytes take about 4.3 seconds to send.
pub const CHUNK_BYTES: usize = 4096;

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

/// Writes `data` through `write` in chunks of at most [`CHUNK_BYTES`].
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
) -> Result<usize, ChunkError> {
    let mut offset = 0;
    while offset < data.len() {
        let end = data.len().min(offset + CHUNK_BYTES);
        let chunk = &data[offset..end];
        match write(chunk) {
            Ok(accepted) => {
                let accepted = accepted.min(chunk.len());
                offset += accepted;
                if accepted != chunk.len() {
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
