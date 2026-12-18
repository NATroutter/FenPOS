//! A chunk counts as written only once it has left the port, and fails only after the port has
//! made no progress for a whole write timeout.
//!
//! The scripted queue pins the accounting: the drain wait, the inactivity deadline and how
//! progress resets it, what is reported sent and what is discarded. On Linux a pseudo terminal pair then shows the same code on a real
//! kernel: backpressure through EAGAIN, the deadline holding while the reader stalls, and a hung
//! up peer reported as a lost device.

use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use fenpos_agent::serial::bounded::{OutputQueue, write_within};

/// A port whose output queue drains by a fixed amount each time it is checked.
struct ScriptedQueue {
    /// Bytes the port takes per `try_write` call, in order. Once used up, every call would block.
    room: VecDeque<usize>,
    /// Bytes accepted and not yet sent.
    queue: usize,
    /// Bytes that leave the queue each time it is checked.
    drain_per_check: usize,
    /// Bytes that will ever leave the queue. After that the printer takes nothing more.
    sendable: usize,
    queued_calls: usize,
    discarded: bool,
    write_error: Option<io::ErrorKind>,
    queue_error: Option<io::ErrorKind>,
}

impl ScriptedQueue {
    fn new(room: &[usize], drain_per_check: usize) -> ScriptedQueue {
        ScriptedQueue {
            room: room.iter().copied().collect(),
            queue: 0,
            drain_per_check,
            sendable: usize::MAX,
            queued_calls: 0,
            discarded: false,
            write_error: None,
            queue_error: None,
        }
    }
}

impl OutputQueue for ScriptedQueue {
    fn try_write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(kind) = self.write_error {
            return Err(io::Error::new(kind, "scripted"));
        }
        match self.room.pop_front() {
            Some(room) => {
                let taken = room.min(buf.len());
                self.queue += taken;
                Ok(taken)
            }
            None => Err(io::Error::new(io::ErrorKind::WouldBlock, "full")),
        }
    }

    /// The printer keeps taking data while the writer waits.
    fn wait_writable(&mut self, timeout: Duration) -> io::Result<()> {
        std::thread::sleep(timeout.min(Duration::from_millis(5)));
        let leaving = self.drain_per_check.min(self.sendable).min(self.queue);
        self.sendable -= leaving;
        self.queue -= leaving;
        Ok(())
    }

    fn queued(&mut self) -> io::Result<usize> {
        if let Some(kind) = self.queue_error {
            return Err(io::Error::new(kind, "scripted"));
        }
        self.queued_calls += 1;
        let queued = self.queue;
        let leaving = self.drain_per_check.min(self.sendable).min(self.queue);
        self.sendable -= leaving;
        self.queue -= leaving;
        Ok(queued)
    }

    fn discard_queued(&mut self) -> io::Result<()> {
        self.discarded = true;
        self.queue = 0;
        Ok(())
    }
}

/// A port that reports itself writable yet refuses every write, as a printer out of paper can.
struct ReadyButRefusing {
    attempts: usize,
}

impl OutputQueue for ReadyButRefusing {
    fn try_write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        self.attempts += 1;
        Err(io::Error::new(io::ErrorKind::WouldBlock, "refused"))
    }

    fn wait_writable(&mut self, _timeout: Duration) -> io::Result<()> {
        Ok(())
    }

    fn queued(&mut self) -> io::Result<usize> {
        Ok(1)
    }

    fn discard_queued(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_port_that_is_ready_but_refuses_every_write_is_not_spun_on() {
    let mut port = ReadyButRefusing { attempts: 0 };

    let sent = write_within(&mut port, &[0u8; 10], Duration::from_millis(100)).unwrap();

    assert_eq!(sent, 0);
    // Retrying every few milliseconds allows about twenty attempts in the window.
    assert!(port.attempts < 100, "{} attempts", port.attempts);
}

#[test]
fn success_waits_until_the_queue_has_drained() {
    let mut port = ScriptedQueue::new(&[1000], 250);

    assert_eq!(
        write_within(&mut port, &[0; 1000], Duration::from_secs(2)).unwrap(),
        1000
    );

    // 1000, 750, 500, 250 still queued, then empty: the write waited for every byte to go.
    assert_eq!(port.queued_calls, 5);
    assert!(!port.discarded);
}

#[test]
fn a_queue_that_stops_draining_reports_only_what_was_sent_and_discards_the_rest() {
    // 700 of the 1000 leave the port, then the printer stops taking data.
    let mut port = ScriptedQueue::new(&[1000], 1000);
    port.sendable = 700;
    let started = Instant::now();

    let sent = write_within(&mut port, &[0; 1000], Duration::from_millis(200)).unwrap();

    let elapsed = started.elapsed();
    assert_eq!(sent, 700);
    assert!(port.discarded);
    assert!(elapsed >= Duration::from_millis(200), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(600), "{elapsed:?}");
}

#[test]
fn a_slow_but_steady_drain_outlasting_the_timeout_succeeds() {
    // Ten bytes leave per check, so draining takes a hundred checks, far past the timeout.
    let mut port = ScriptedQueue::new(&[1000], 10);
    let timeout = Duration::from_millis(50);
    let started = Instant::now();

    assert_eq!(write_within(&mut port, &[0; 1000], timeout).unwrap(), 1000);

    assert!(started.elapsed() > timeout * 3, "{:?}", started.elapsed());
    assert!(!port.discarded);
}

#[test]
fn a_port_accepting_slowly_but_steadily_outlasting_the_timeout_succeeds() {
    // Ten bytes at a time with a wait between, a hundred times over.
    let room: Vec<usize> = (0..100).flat_map(|_| [10, 0]).collect();
    let mut port = ScriptedQueue::new(&room, 1000);
    let timeout = Duration::from_millis(50);
    let started = Instant::now();

    assert_eq!(write_within(&mut port, &[0; 1000], timeout).unwrap(), 1000);

    assert!(started.elapsed() > timeout * 3, "{:?}", started.elapsed());
}

#[test]
fn a_drain_that_stops_fails_one_timeout_after_the_last_progress() {
    // 700 bytes leave ten at a time, which takes at least 350 ms, then the printer stops.
    let mut port = ScriptedQueue::new(&[1000], 10);
    port.sendable = 700;
    let timeout = Duration::from_millis(200);
    let started = Instant::now();

    let sent = write_within(&mut port, &[0; 1000], timeout).unwrap();

    let elapsed = started.elapsed();
    assert_eq!(sent, 700);
    assert!(port.discarded);
    // At least the 350 ms of draining plus one full timeout of silence. A deadline counted from
    // the start would have failed at 200 ms with fewer bytes sent.
    assert!(elapsed >= Duration::from_millis(540), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(2500), "{elapsed:?}");
}

#[test]
fn a_port_that_takes_part_of_the_chunk_before_the_deadline_reports_the_part_sent() {
    // The port takes 300 bytes and then never has room again. All 300 leave it.
    let mut port = ScriptedQueue::new(&[300], 300);

    let sent = write_within(&mut port, &[0; 1000], Duration::from_millis(100)).unwrap();

    assert_eq!(sent, 300);
}

#[test]
fn bytes_accepted_in_pieces_all_count() {
    let mut port = ScriptedQueue::new(&[100, 0, 400, 500], 1000);

    assert_eq!(
        write_within(&mut port, &[0; 1000], Duration::from_secs(2)).unwrap(),
        1000
    );
}

#[test]
fn a_write_error_means_the_device_is_lost() {
    for kind in [io::ErrorKind::BrokenPipe, io::ErrorKind::Other] {
        let mut port = ScriptedQueue::new(&[1000], 1000);
        port.write_error = Some(kind);

        let error = write_within(&mut port, &[0; 10], Duration::from_secs(1)).unwrap_err();

        assert_eq!(error.kind(), kind);
    }
}

#[test]
fn an_error_while_draining_means_the_device_is_lost() {
    let mut port = ScriptedQueue::new(&[1000], 0);
    port.queue_error = Some(io::ErrorKind::Other);

    assert!(write_within(&mut port, &[0; 10], Duration::from_secs(1)).is_err());
}

#[test]
fn an_empty_chunk_is_sent_at_once() {
    let mut port = ScriptedQueue::new(&[], 0);

    assert_eq!(
        write_within(&mut port, &[], Duration::from_secs(1)).unwrap(),
        0
    );
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::Read;
    use std::os::fd::{AsFd, OwnedFd};
    use std::thread;
    use std::time::{Duration, Instant};

    use fenpos_agent::serial::bounded::write_within;
    use fenpos_agent::serial::platform_linux::{FdQueue, set_nonblocking};
    use nix::sys::termios::{SetArg, cfmakeraw, tcgetattr, tcsetattr};

    /// A pty pair with the slave raw and nonblocking, standing in for a serial port. The master
    /// is the printer end.
    fn port() -> (OwnedFd, OwnedFd) {
        let pty = nix::pty::openpty(None, None).unwrap();
        let mut termios = tcgetattr(&pty.slave).unwrap();
        cfmakeraw(&mut termios);
        tcsetattr(&pty.slave, SetArg::TCSANOW, &termios).unwrap();
        set_nonblocking(pty.slave.as_fd()).unwrap();
        (pty.master, pty.slave)
    }

    #[test]
    fn a_reading_peer_receives_every_byte_and_the_write_reports_all_of_it() {
        let (master, slave) = port();
        let payload: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let expected = payload.len();
        let reader = thread::spawn(move || {
            let mut master = std::fs::File::from(master);
            let mut received = Vec::new();
            let mut buf = [0u8; 8192];
            while received.len() < expected {
                let count = master.read(&mut buf).unwrap();
                received.extend_from_slice(&buf[..count]);
            }
            received
        });

        let sent = write_within(
            &mut FdQueue::new(slave.as_fd()),
            &payload,
            Duration::from_secs(10),
        )
        .unwrap();

        assert_eq!(sent, payload.len());
        assert_eq!(reader.join().unwrap(), payload);
    }

    #[test]
    fn a_stalled_peer_never_holds_the_write_past_its_deadline() {
        let (_master, slave) = port();
        let payload = vec![0x55u8; 4 * 1024 * 1024];
        let started = Instant::now();

        let sent = write_within(
            &mut FdQueue::new(slave.as_fd()),
            &payload,
            Duration::from_millis(300),
        )
        .unwrap();

        let elapsed = started.elapsed();
        // The kernel took what fits in its buffer and then pushed back with EAGAIN.
        assert!(sent > 0 && sent < payload.len(), "sent {sent}");
        assert!(elapsed >= Duration::from_millis(300), "{elapsed:?}");
        assert!(elapsed < Duration::from_millis(900), "{elapsed:?}");
    }

    #[test]
    fn a_hung_up_peer_is_a_lost_device() {
        let (master, slave) = port();
        drop(master);

        let error = write_within(
            &mut FdQueue::new(slave.as_fd()),
            b"receipt",
            Duration::from_secs(1),
        )
        .unwrap_err();

        assert_eq!(error.raw_os_error(), Some(nix::libc::EIO));
    }
}
