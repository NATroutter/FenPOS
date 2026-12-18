//! The pending work for one printer, drained by a single worker thread.
//!
//! One queue and one worker per device is what keeps devices independent: a jammed or
//! disconnected printer holds up only its own work, never another device's. A single worker also
//! means jobs reach the paper in submission order without any further coordination.
//!
//! The queue holds fully compiled payloads, so a job that gets this far can only fail for
//! hardware reasons. Submission is refused rather than deferred when the device cannot print.
//! Accepting work for an unplugged printer only converts an immediate, actionable error into a
//! receipt that appears at an unpredictable time.
//!
//! The worker is started explicitly by [`PrintQueue::start`] rather than by the constructor, so
//! ownership of the thread is visible at the call site and startup can stage jobs before anything
//! begins printing.
//!
//! Locking: one mutex guards the pending jobs, the paused flag, the lifecycle and the job in
//! flight, and one condition variable announces the changes someone waits for: a submission, a
//! resume, a shutdown and the worker's exit. Pausing and clearing do not notify, because neither
//! gives the worker anything to do. Job transitions fire the
//! job's listener, so they always run with that mutex released. The port is never called with it
//! held either, so a port that blocks for a write timeout cannot stall a submission.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::logging;
use crate::print::job::PrintJob;
use crate::serial::port::{PrinterPort, PrinterWriteError};
use crate::util::text::safe;

/// The failure recorded for a job still being written when shutdown gives up waiting.
const SHUTDOWN_WHILE_PRINTING: &str = "Shutdown while printing; outcome unknown";

/// How long an idle worker waits before checking its state again.
///
/// Every change a worker acts on also wakes it directly: a submission, a resume and a shutdown
/// all notify the condition variable. This is only a backstop against a missed notification, so
/// it is long enough that an idle queue costs nothing.
pub const IDLE_BACKSTOP: Duration = Duration::from_secs(5);

/// A job the queue would not take.
///
/// Every reason is temporary and about the device rather than the request: the same request may
/// well succeed a moment later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueRejected {
    /// One of [`QueueRejected::DEVICE_UNAVAILABLE`], [`QueueRejected::DEVICE_PAUSED`] or
    /// [`QueueRejected::QUEUE_FULL`].
    pub code: &'static str,
    pub message: String,
}

impl QueueRejected {
    /// The port is not open or the queue is shutting down, so nothing would print.
    pub const DEVICE_UNAVAILABLE: &'static str = "device_unavailable";
    /// An operator has stopped this device from printing.
    pub const DEVICE_PAUSED: &'static str = "device_paused";
    /// The device already has as many jobs pending as it is allowed.
    pub const QUEUE_FULL: &'static str = "queue_full";

    fn new(code: &'static str, message: String) -> QueueRejected {
        QueueRejected { code, message }
    }
}

impl fmt::Display for QueueRejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for QueueRejected {}

/// Lifecycle of the queue itself, distinct from whether an operator has paused it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    /// Created. Jobs may be staged but nothing is printed yet.
    New,
    /// The worker is running.
    Running,
    /// Shut down for good. No further work is accepted.
    Stopped,
}

/// Whether the worker thread is alive, so shutdown knows whether there is anything to wait for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Worker {
    NotStarted,
    Running,
    Exited,
}

struct Inner {
    lifecycle: Lifecycle,
    worker: Worker,
    paused: bool,
    pending: VecDeque<Arc<PrintJob>>,
    /// The job the worker has taken and not yet settled.
    ///
    /// Whoever takes it out settles the job: the worker once its write returns, or shutdown once
    /// its grace runs out. Taking it under the lock is what stops both from settling the same job.
    in_flight: Option<Arc<PrintJob>>,
}

/// What the worker thread shares with the queue.
struct Shared {
    port: Arc<dyn PrinterPort>,
    inner: Mutex<Inner>,
    changed: Condvar,
    /// How many times the worker woke because its wait ran out rather than because of a change.
    idle_wakeups: AtomicU64,
}

impl Shared {
    /// Every write under this lock leaves the fields consistent, so a poisoned lock is still
    /// usable.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn device(&self) -> String {
        safe(self.port.device_name())
    }
}

/// A bounded print queue for one device.
pub struct PrintQueue {
    shared: Arc<Shared>,
    capacity: usize,
    /// Kept until the worker is known to have exited, so a shutdown that timed out can still be
    /// followed by one that joins it.
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl PrintQueue {
    /// Creates a queue holding at most `capacity` pending jobs for `port`.
    ///
    /// Job state changes are reported through the listener each job was created with, which runs
    /// on this queue's worker thread. A listener must not panic: the panic would unwind through
    /// the worker and stop this queue for every job behind it.
    ///
    /// # Panics
    ///
    /// If `capacity` is zero. The wire format bounds the configured depth to at least one.
    pub fn new(port: Arc<dyn PrinterPort>, capacity: usize) -> PrintQueue {
        assert!(capacity >= 1, "capacity must be at least 1, got {capacity}");
        PrintQueue {
            shared: Arc::new(Shared {
                port,
                inner: Mutex::new(Inner {
                    lifecycle: Lifecycle::New,
                    worker: Worker::NotStarted,
                    paused: false,
                    pending: VecDeque::new(),
                    in_flight: None,
                }),
                changed: Condvar::new(),
                idle_wakeups: AtomicU64::new(0),
            }),
            capacity,
            handle: Mutex::new(None),
        }
    }

    /// How many times the idle worker woke on its own timer. Exposed so tests can prove an idle
    /// queue is not polling.
    #[doc(hidden)]
    pub fn idle_wakeups(&self) -> u64 {
        self.shared.idle_wakeups.load(Ordering::Relaxed)
    }

    /// The port this queue feeds, so a caller can tell whether it has been replaced.
    pub fn port(&self) -> &Arc<dyn PrinterPort> {
        &self.shared.port
    }

    /// The most jobs this queue will hold pending at once.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Starts the worker thread. Does nothing if it is already running or has been shut down.
    pub fn start(&self) {
        {
            let mut inner = self.shared.lock();
            if inner.lifecycle != Lifecycle::New {
                return;
            }
            inner.lifecycle = Lifecycle::Running;
            inner.worker = Worker::Running;
        }
        let shared = self.shared.clone();
        // A thread name with a NUL in it panics, and the name comes from the server.
        let name = format!(
            "fenpos-agent-printer-{}",
            self.shared.port.device_name().replace('\0', "")
        );
        let spawned = thread::Builder::new()
            .name(name)
            .spawn(move || work(shared));
        match spawned {
            Ok(handle) => *lock(&self.handle) = Some(handle),
            Err(e) => {
                // Nothing would ever drain this queue, so it refuses work from now on rather
                // than accepting jobs that can never print.
                logging::error(&format!(
                    "[{}] Could not start the print worker: {e}",
                    self.shared.device()
                ));
                self.shared.lock().worker = Worker::NotStarted;
                self.shutdown(Duration::ZERO);
            }
        }
    }

    /// Accepts a compiled job for printing.
    ///
    /// Refused if the queue is shutting down, the device is paused, the port is not open, or the
    /// device already has as many jobs pending as it is allowed, checked in that order.
    pub fn submit(&self, job: Arc<PrintJob>) -> Result<(), QueueRejected> {
        let device = self.shared.port.device_name();
        // Read before taking the lock, so a port busy with a write cannot stall a submission.
        let status = self.shared.port.status();
        let open = self.shared.port.is_open();

        let mut inner = self.shared.lock();
        if inner.lifecycle == Lifecycle::Stopped {
            return Err(QueueRejected::new(
                QueueRejected::DEVICE_UNAVAILABLE,
                format!("Device {device} is shutting down"),
            ));
        }
        if inner.paused {
            return Err(QueueRejected::new(
                QueueRejected::DEVICE_PAUSED,
                format!("Device {device} is paused"),
            ));
        }
        if !open {
            return Err(QueueRejected::new(
                QueueRejected::DEVICE_UNAVAILABLE,
                format!("Device {device} is {}", status.label()),
            ));
        }
        if inner.pending.len() >= self.capacity {
            return Err(QueueRejected::new(
                QueueRejected::QUEUE_FULL,
                format!(
                    "Device {device} already has {} jobs waiting",
                    inner.pending.len()
                ),
            ));
        }
        inner.pending.push_back(job);
        self.shared.changed.notify_all();
        Ok(())
    }

    /// Stops feeding the printer, leaving queued jobs in place.
    pub fn pause(&self) {
        self.shared.lock().paused = true;
        logging::info(&format!("[{}] Printing paused", self.shared.device()));
    }

    /// Resumes feeding the printer.
    pub fn resume(&self) {
        self.shared.lock().paused = false;
        self.shared.changed.notify_all();
        logging::info(&format!("[{}] Printing resumed", self.shared.device()));
    }

    pub fn is_paused(&self) -> bool {
        self.shared.lock().paused
    }

    /// How many jobs are waiting, excluding any currently being written.
    pub fn depth(&self) -> usize {
        self.shared.lock().pending.len()
    }

    /// The jobs currently waiting, in printing order.
    pub fn pending_jobs(&self) -> Vec<Arc<PrintJob>> {
        self.shared.lock().pending.iter().cloned().collect()
    }

    /// Cancels every waiting job and returns how many were cancelled.
    pub fn clear(&self) -> usize {
        let drained: Vec<Arc<PrintJob>> = self.shared.lock().pending.drain(..).collect();
        let cancelled = drained.iter().filter(|job| job.cancel()).count();
        logging::info(&format!(
            "[{}] Cleared {cancelled} queued job(s)",
            self.shared.device()
        ));
        cancelled
    }

    /// Stops the worker and settles every outstanding job.
    ///
    /// Waiting jobs are cancelled rather than kept, because nothing persists them and a job that
    /// survived a restart could print long after anyone wanted it. The worker gets up to `grace`
    /// to finish the job it is writing. A job still being written after that is marked failed
    /// rather than completed: a serial write cannot be interrupted, so its true outcome is
    /// unknown, and claiming success would be a guess. The worker thread is then left to finish
    /// that write on its own and exits without touching the job again.
    ///
    /// Safe to call more than once. A later call waits for a worker an earlier one gave up on.
    pub fn shutdown(&self, grace: Duration) {
        let drained: Vec<Arc<PrintJob>> = {
            let mut inner = self.shared.lock();
            inner.lifecycle = Lifecycle::Stopped;
            inner.paused = false;
            self.shared.changed.notify_all();
            inner.pending.drain(..).collect()
        };
        let cancelled = drained.iter().filter(|job| job.cancel()).count();

        let deadline = Instant::now().checked_add(grace);
        let (stranded, exited) = {
            let mut inner = self.shared.lock();
            while inner.worker == Worker::Running {
                let wait = match deadline {
                    Some(deadline) => match deadline.checked_duration_since(Instant::now()) {
                        Some(left) if !left.is_zero() => left,
                        _ => break,
                    },
                    // A grace too large to add to the clock means waiting as long as it takes.
                    None => Duration::from_secs(1),
                };
                inner = self
                    .shared
                    .changed
                    .wait_timeout(inner, wait)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            (inner.in_flight.take(), inner.worker == Worker::Exited)
        };

        if let Some(job) = stranded
            && !job.is_terminal()
        {
            job.fail(SHUTDOWN_WHILE_PRINTING);
        }
        if exited && let Some(handle) = lock(&self.handle).take() {
            let _ = handle.join();
        }
        if cancelled > 0 {
            logging::info(&format!(
                "[{}] Cancelled {cancelled} queued job(s) during shutdown",
                self.shared.device()
            ));
        }
    }
}

impl fmt::Debug for PrintQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.shared.lock();
        f.debug_struct("PrintQueue")
            .field("device", &self.shared.port.device_name())
            .field("capacity", &self.capacity)
            .field("depth", &inner.pending.len())
            .field("paused", &inner.paused)
            .field("lifecycle", &inner.lifecycle)
            .finish()
    }
}

impl Drop for PrintQueue {
    /// A queue dropped without a shutdown would leave its worker running and its jobs queued
    /// forever, so it is shut down with no grace.
    fn drop(&mut self) {
        self.shutdown(Duration::ZERO);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Marks the worker exited however it leaves, so shutdown never waits on a thread that is gone.
struct ExitGuard<'a>(&'a Shared);

impl Drop for ExitGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().worker = Worker::Exited;
        self.0.changed.notify_all();
    }
}

/// The worker thread: takes jobs in order and prints them until the queue stops.
fn work(shared: Arc<Shared>) {
    let _exit = ExitGuard(&shared);
    while let Some(job) = next_job(&shared) {
        print(&shared, &job);
    }
}

/// Waits for a job to print, or returns `None` once the queue has stopped.
fn next_job(shared: &Shared) -> Option<Arc<PrintJob>> {
    let mut inner = shared.lock();
    loop {
        if inner.lifecycle != Lifecycle::Running {
            return None;
        }
        if !inner.paused
            && let Some(job) = inner.pending.pop_front()
        {
            inner.in_flight = Some(job.clone());
            return Some(job);
        }
        let (guard, timeout) = shared
            .changed
            .wait_timeout(inner, IDLE_BACKSTOP)
            .unwrap_or_else(|e| e.into_inner());
        inner = guard;
        if timeout.timed_out() {
            shared.idle_wakeups.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Writes one job and records the outcome.
///
/// A failure is logged and the loop continues: one unprintable job must not take the device out
/// of service for every job behind it.
fn print(shared: &Shared, job: &Arc<PrintJob>) {
    let device = shared.device();
    if !job.begin_printing() {
        shared.lock().in_flight = None;
        // Cancelled between submission and now. Not a fault, but a job that reached the front of
        // the queue and never printed is exactly what someone works backwards from when a receipt
        // is missing, so it says so rather than vanishing.
        logging::info(&format!(
            "[{device}] Skipped job {}: it was {} before printing started",
            job.id(),
            job.state().wire()
        ));
        return;
    }

    let outcome = job
        .payload()
        .map_err(|released| PrinterWriteError::new(released.to_string()))
        .and_then(|payload| shared.port.write(&payload));

    if shared.lock().in_flight.take().is_none() {
        logging::warn(&format!(
            "[{device}] Job {} finished writing after shutdown had already failed it",
            job.id()
        ));
        return;
    }
    match outcome {
        Ok(()) => {
            job.complete();
            logging::info(&format!(
                "[{device}] Printed job {} ({} lines, {} bytes)",
                job.id(),
                job.lines(),
                job.byte_count()
            ));
        }
        Err(e) => {
            job.fail(e.message());
            logging::error(&format!(
                "[{device}] Job {} failed: {}",
                job.id(),
                safe(e.message())
            ));
        }
    }
}
