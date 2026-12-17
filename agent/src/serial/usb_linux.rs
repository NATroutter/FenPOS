//! USB printer-class devices on Linux, written through their `/dev/usb/lp*` nodes.
//!
//! The node has no baud rate, parity or flow control to set, because the kernel's printer driver
//! speaks USB to the device itself. Opening it and writing is all there is.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::time::Duration;

use nix::errno::Errno;
use nix::fcntl::{OFlag, open};
use nix::sys::stat::Mode;

use super::bounded;
use super::platform_linux::FdQueue;
use super::system::{OpenError, RawPort};

/// Opens the printer node at `path` for writing.
///
/// The descriptor is nonblocking so a printer that stops taking data is caught by `timeout`
/// instead of holding the writer forever. A node that is gone is [`OpenError::NotFound`]. Any other
/// failure, usually another process holding the printer, is [`OpenError::Busy`].
pub fn open_lp(path: &Path, timeout: Duration) -> Result<Box<dyn RawPort + Send>, OpenError> {
    let fd = open(
        path,
        OFlag::O_WRONLY | OFlag::O_NONBLOCK | OFlag::O_NOCTTY,
        Mode::empty(),
    )
    .map_err(|errno| match errno {
        Errno::ENOENT => OpenError::NotFound,
        other => OpenError::Busy(other.desc().to_string()),
    })?;
    Ok(Box::new(LpPort { fd, timeout }))
}

struct LpPort {
    fd: OwnedFd,
    timeout: Duration,
}

impl RawPort for LpPort {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        bounded::write_within(
            &mut FdQueue::without_queue(self.fd.as_fd()),
            buf,
            self.timeout,
        )
    }
}
