//! USB printer-class devices on Linux, written through their `/dev/usb/lp*` nodes.
//!
//! The node has no baud rate, parity or flow control to set, because the kernel's printer driver
//! speaks USB to the device itself. Opening it and writing is all there is.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use nix::errno::Errno;
use nix::fcntl::{OFlag, open};
use nix::sys::stat::Mode;

use super::bounded;
use super::platform_linux::FdQueue;
use super::sysfs;
use super::system::{OpenError, RawPort};

/// Opens the printer node at `path` for writing. `sys_root` is where sysfs is mounted, which is
/// asked after each write whether the printer is still attached.
///
/// The descriptor is nonblocking so a printer that stops taking data is caught by `timeout`
/// instead of holding the writer forever. A node that is gone, or whose printer has been
/// unplugged, is [`OpenError::NotFound`]. See [`lp_open_failure`] for the rest.
pub fn open_lp(
    path: &Path,
    sys_root: &Path,
    timeout: Duration,
) -> Result<Box<dyn RawPort + Send>, OpenError> {
    let fd = open(
        path,
        OFlag::O_WRONLY | OFlag::O_NONBLOCK | OFlag::O_NOCTTY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(lp_open_failure)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    Ok(Box::new(LpPort {
        fd,
        timeout,
        sys_root: sys_root.to_path_buf(),
        name,
    }))
}

/// Maps why opening the node failed.
///
/// ENOENT, ENODEV and ENXIO all mean the printer is gone, which is not another program holding
/// it, so they are [`OpenError::NotFound`] and the operator is not told to look for a competing
/// process. EACCES and EPERM mean the agent may not open the node, usually because it is not in
/// the `lp` group, so they are [`OpenError::Failed`] with the system's reason. Anything else,
/// usually another process holding the printer, is [`OpenError::Busy`].
pub fn lp_open_failure(errno: Errno) -> OpenError {
    match errno {
        Errno::ENOENT | Errno::ENODEV | Errno::ENXIO => OpenError::NotFound,
        Errno::EACCES | Errno::EPERM => OpenError::Failed(errno.desc().to_string()),
        other => OpenError::Busy(other.desc().to_string()),
    }
}

struct LpPort {
    fd: OwnedFd,
    timeout: Duration,
    sys_root: PathBuf,
    /// The node's name, `lp0`, which is also its sysfs entry.
    name: String,
}

impl RawPort for LpPort {
    /// A printer unplugged during the last transfer still reports that transfer as done, because
    /// the driver completes the transfers it kills on disconnect and a nonblocking descriptor
    /// never hears how they ended. The driver drops the sysfs entry before it kills them, so a
    /// write that went out in full counts only while the entry is still there.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = bounded::write_within(
            &mut FdQueue::without_queue(self.fd.as_fd()),
            buf,
            self.timeout,
        )?;
        if written == buf.len()
            && !buf.is_empty()
            && !sysfs::usb_printer_attached(&self.sys_root, &self.name)
        {
            return Err(io::Error::from_raw_os_error(Errno::ENODEV as i32));
        }
        Ok(written)
    }
}
