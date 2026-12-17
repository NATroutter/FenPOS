//! Parity and flow control on Linux, set through termios after the port opens.
//!
//! The crate offers only none, odd and even parity and one hardware and one software flow mode.
//! The panel offers more: MARK and SPACE parity, and XON/XOFF in each direction on its own.
//! Linux has a single combined RTS/CTS setting and no DSR/DTR flow control at all.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::time::Duration;

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::termios::{
    ControlFlags, FlushArg, InputFlags, SetArg, tcflush, tcgetattr, tcsetattr,
};

use crate::device::settings::SerialSettings;
use crate::enums::{FlowControl, Parity};
use crate::serial::bounded::OutputQueue;

/// Shown to the operator when a device asks for DSR or DTR flow control on Linux.
pub const DSR_DTR_UNAVAILABLE: &str = "DSR/DTR flow control is only available on Windows";

/// The termios flags one set of panel settings turns on and off.
///
/// Every flag the settings decide is either in a set field or in a clear field, so the result
/// does not depend on what the port was left with before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermiosPlan {
    pub cflag_set: ControlFlags,
    pub cflag_clear: ControlFlags,
    pub iflag_set: InputFlags,
    pub iflag_clear: InputFlags,
}

const PARITY_FLAGS: ControlFlags = ControlFlags::PARENB
    .union(ControlFlags::PARODD)
    .union(ControlFlags::CMSPAR);

const SOFTWARE_FLOW_FLAGS: InputFlags = InputFlags::IXON
    .union(InputFlags::IXOFF)
    .union(InputFlags::IXANY);

/// Works out the termios flags for `parity` and `flow`.
///
/// Fails with [`DSR_DTR_UNAVAILABLE`] for DSR or DTR flow control, which Linux cannot do.
pub fn termios_plan(parity: Parity, flow: FlowControl) -> Result<TermiosPlan, String> {
    let parity_set = match parity {
        Parity::None => ControlFlags::empty(),
        Parity::Odd => ControlFlags::PARENB | ControlFlags::PARODD,
        Parity::Even => ControlFlags::PARENB,
        // CMSPAR makes the parity bit fixed: PARODD then means always 1 (mark), its absence
        // always 0 (space).
        Parity::Mark => ControlFlags::PARENB | ControlFlags::CMSPAR | ControlFlags::PARODD,
        Parity::Space => ControlFlags::PARENB | ControlFlags::CMSPAR,
    };
    let (flow_cflag, flow_iflag) = match flow {
        FlowControl::None => (ControlFlags::empty(), InputFlags::empty()),
        // Linux drives RTS and watches CTS together, so either panel choice means both.
        FlowControl::Rts | FlowControl::Cts => (ControlFlags::CRTSCTS, InputFlags::empty()),
        // IXOFF makes this side send XOFF when its input fills up. IXON makes it pause output
        // when the printer sends XOFF.
        FlowControl::XonxoffIn => (ControlFlags::empty(), InputFlags::IXOFF),
        FlowControl::XonxoffOut => (ControlFlags::empty(), InputFlags::IXON),
        FlowControl::Dsr | FlowControl::Dtr => return Err(DSR_DTR_UNAVAILABLE.to_string()),
    };
    let cflag_set = parity_set | flow_cflag;
    let iflag_set = flow_iflag;
    Ok(TermiosPlan {
        cflag_set,
        cflag_clear: (PARITY_FLAGS | ControlFlags::CRTSCTS) - cflag_set,
        iflag_set,
        iflag_clear: SOFTWARE_FLOW_FLAGS - iflag_set,
    })
}

/// Whether the plan's flags are what the port now holds, given the flags read back from it.
///
/// Some USB serial drivers silently drop CMSPAR or CRTSCTS instead of refusing them. Printing
/// would then go out with the wrong parity or no flow control, so a dropped flag fails the
/// connection with a message naming the setting.
pub fn verify(
    plan: &TermiosPlan,
    applied_cflag: ControlFlags,
    applied_iflag: InputFlags,
    parity: Parity,
    flow: FlowControl,
) -> Result<(), String> {
    let parity_held = applied_cflag & PARITY_FLAGS == plan.cflag_set & PARITY_FLAGS;
    if !parity_held {
        return Err(format!(
            "{} parity is not supported by this port's driver",
            parity.wire()
        ));
    }
    let hardware_held =
        applied_cflag & ControlFlags::CRTSCTS == plan.cflag_set & ControlFlags::CRTSCTS;
    let software_held = applied_iflag & (InputFlags::IXON | InputFlags::IXOFF)
        == plan.iflag_set & (InputFlags::IXON | InputFlags::IXOFF);
    if !hardware_held || !software_held {
        return Err(format!(
            "{} flow control is not supported by this port's driver",
            flow.wire()
        ));
    }
    Ok(())
}

/// Makes writes to `fd` return at once instead of blocking, so [`FdQueue`] can bound them.
pub fn set_nonblocking(fd: BorrowedFd<'_>) -> io::Result<()> {
    let flags = fcntl(fd, FcntlArg::F_GETFL).map_err(io::Error::from)?;
    let flags = OFlag::from_bits_retain(flags) | OFlag::O_NONBLOCK;
    fcntl(fd, FcntlArg::F_SETFL(flags)).map_err(io::Error::from)?;
    Ok(())
}

/// A nonblocking tty descriptor as an [`OutputQueue`].
pub struct FdQueue<'fd> {
    fd: BorrowedFd<'fd>,
}

impl<'fd> FdQueue<'fd> {
    /// `fd` must be nonblocking (see [`set_nonblocking`]), or a write can block past the write
    /// timeout.
    pub fn new(fd: BorrowedFd<'fd>) -> FdQueue<'fd> {
        FdQueue { fd }
    }
}

impl OutputQueue for FdQueue<'_> {
    fn try_write(&mut self, buf: &[u8]) -> io::Result<usize> {
        nix::unistd::write(self.fd, buf).map_err(io::Error::from)
    }

    fn wait_writable(&mut self, timeout: Duration) -> io::Result<()> {
        // Rounded up, so a wait shorter than a millisecond still sleeps instead of spinning. A
        // longer wait than the cap just returns early and the caller waits again.
        let millis = timeout
            .as_micros()
            .div_ceil(1000)
            .clamp(1, u128::from(u16::MAX)) as u16;
        let mut fds = [PollFd::new(self.fd, PollFlags::POLLOUT)];
        match poll(&mut fds, PollTimeout::from(millis)) {
            Ok(_) | Err(Errno::EINTR) => {}
            Err(e) => return Err(io::Error::from(e)),
        }
        let hung_up = PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL;
        if fds[0]
            .revents()
            .is_some_and(|events| events.intersects(hung_up))
        {
            return Err(io::Error::from_raw_os_error(Errno::EIO as i32));
        }
        Ok(())
    }

    fn queued(&mut self) -> io::Result<usize> {
        let mut queued: nix::libc::c_int = 0;
        // SAFETY: TIOCOUTQ writes one int through the pointer, which points at a live local.
        let result =
            unsafe { nix::libc::ioctl(self.fd.as_raw_fd(), nix::libc::TIOCOUTQ, &mut queued) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(usize::try_from(queued).unwrap_or(0))
    }

    fn discard_queued(&mut self) -> io::Result<()> {
        tcflush(self.fd, FlushArg::TCOFLUSH).map_err(io::Error::from)
    }
}

/// Refuses settings Linux can never apply, before anything is opened.
pub fn check(settings: &SerialSettings) -> Result<(), String> {
    termios_plan(settings.parity, settings.flow_control).map(|_| ())
}

/// Writes the plan for `settings` to the open port, then reads it back to make sure the driver
/// kept it.
pub fn apply(port: &impl AsRawFd, settings: &SerialSettings) -> Result<(), String> {
    let plan = termios_plan(settings.parity, settings.flow_control)?;
    // SAFETY: the descriptor belongs to `port`, which outlives this borrow because the borrow
    // never leaves this function.
    let fd = unsafe { BorrowedFd::borrow_raw(port.as_raw_fd()) };
    let mut termios =
        tcgetattr(fd).map_err(|e| format!("Could not read the port settings: {e}"))?;
    termios.control_flags.remove(plan.cflag_clear);
    termios.control_flags.insert(plan.cflag_set);
    termios.input_flags.remove(plan.iflag_clear);
    termios.input_flags.insert(plan.iflag_set);
    tcsetattr(fd, SetArg::TCSANOW, &termios)
        .map_err(|e| format!("Could not apply the port settings: {e}"))?;
    let applied =
        tcgetattr(fd).map_err(|e| format!("Could not read the port settings back: {e}"))?;
    verify(
        &plan,
        applied.control_flags,
        applied.input_flags,
        settings.parity,
        settings.flow_control,
    )
}
