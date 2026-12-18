//! One accepted print job and everything known about it.
//!
//! A job is created only after its content has been fully compiled, so it always starts out
//! carrying a ready-to-write payload. Once it reaches a final state the payload is released
//! along with it.
//!
//! A job is created on a request thread, transitioned by its device's queue worker, and read by
//! other threads polling its status. Every transition holds the job's own lock and reports
//! whether it was applied, so two threads racing to cancel and to start printing cannot both win.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};

use crate::enums::JobState;
use crate::print::CompiledJob;

/// Time source shared by a store and the jobs it creates. Injected so tests need not sleep.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Told about every state change a job reaches.
///
/// Called after the transition has been applied and with the job's lock released, because a
/// listener writes to a socket and holding the job locked across that would block every status
/// read behind the network.
///
/// Runs on queue worker threads and on whichever thread cancels or fails a job. It must not
/// panic: nothing between the job and the listener catches it, so a panic unwinds through the
/// queue worker and stops that queue for every job behind it.
pub type JobListener = Arc<dyn Fn(&Arc<PrintJob>, JobState) + Send + Sync>;

/// The job has finished, so its payload was released.
///
/// Reaching this is a bug: nothing reads a payload after the write that ends the job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadReleased;

impl fmt::Display for PayloadReleased {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the job has finished and its payload was released")
    }
}

impl std::error::Error for PayloadReleased {}

/// The parts of a job that change after it is created.
struct Mutable {
    state: JobState,
    started_at: Option<DateTime<Utc>>,
    /// Set by `complete`, `fail` and `cancel` and by nothing else, so a value here is equivalent
    /// to the job being final. Retention relies on that equivalence.
    finished_at: Option<DateTime<Utc>>,
    failure: Option<String>,
    /// Held only while it may still be written. Kept until the record is evicted, it would let a
    /// server choose how much memory a day's printing occupied.
    payload: Option<Arc<Vec<u8>>>,
}

/// A print job, shared as `Arc<PrintJob>`.
pub struct PrintJob {
    id: String,
    device: String,
    byte_count: usize,
    lines: u32,
    submitted_at: DateTime<Utc>,
    clock: Clock,
    listener: JobListener,
    inner: Mutex<Mutable>,
}

impl PrintJob {
    /// Creates a queued job holding `compiled`.
    pub fn new(
        id: String,
        device: String,
        compiled: CompiledJob,
        clock: Clock,
        listener: JobListener,
    ) -> Arc<PrintJob> {
        let submitted_at = clock();
        let byte_count = compiled.payload.len();
        // The payload is held until the job prints, so whatever spare capacity rendering left in
        // it is given back first.
        let mut payload = compiled.payload;
        payload.shrink_to_fit();
        Arc::new(PrintJob {
            id,
            device,
            byte_count,
            lines: compiled.lines,
            submitted_at,
            clock,
            listener,
            inner: Mutex::new(Mutable {
                state: JobState::Queued,
                started_at: None,
                finished_at: None,
                failure: None,
                payload: Some(Arc::new(payload)),
            }),
        })
    }

    /// The short public identifier.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The name of the device this job prints on.
    pub fn device(&self) -> &str {
        &self.device
    }

    /// The number of text lines after wrapping.
    pub fn lines(&self) -> u32 {
        self.lines
    }

    /// The payload size in bytes, which outlives the payload itself.
    pub fn byte_count(&self) -> usize {
        self.byte_count
    }

    /// When the job was accepted.
    pub fn submitted_at(&self) -> DateTime<Utc> {
        self.submitted_at
    }

    /// The current state.
    pub fn state(&self) -> JobState {
        self.lock().state
    }

    /// When printing began, if it has.
    pub fn started_at(&self) -> Option<DateTime<Utc>> {
        self.lock().started_at
    }

    /// When the job reached a final state, if it has.
    pub fn finished_at(&self) -> Option<DateTime<Utc>> {
        self.lock().finished_at
    }

    /// Why the job failed, if it did.
    pub fn error(&self) -> Option<String> {
        self.lock().failure.clone()
    }

    /// Whether the job can no longer change state.
    pub fn is_terminal(&self) -> bool {
        self.lock().state.is_terminal()
    }

    /// The compiled ESC/POS payload, shared rather than copied because this is the hot path to
    /// the printer and the bytes never change. The buffer is moved into the `Arc` as it is, so a
    /// large job is never duplicated in memory.
    pub fn payload(&self) -> Result<Arc<Vec<u8>>, PayloadReleased> {
        self.lock().payload.clone().ok_or(PayloadReleased)
    }

    /// Moves the job from queued to printing.
    ///
    /// Returns false if it was no longer queued, for instance because it was cancelled, in which
    /// case it must not be printed.
    pub fn begin_printing(self: &Arc<Self>) -> bool {
        {
            let mut inner = self.lock();
            if inner.state != JobState::Queued {
                return false;
            }
            inner.state = JobState::Printing;
            inner.started_at = Some((self.clock)());
        }
        self.announce(JobState::Printing);
        true
    }

    /// Records a successful print.
    pub fn complete(self: &Arc<Self>) {
        {
            let mut inner = self.lock();
            inner.state = JobState::Completed;
            inner.finished_at = Some((self.clock)());
            inner.payload = None;
        }
        self.announce(JobState::Completed);
    }

    /// Records a failure and why it happened.
    pub fn fail(self: &Arc<Self>, reason: impl Into<String>) {
        {
            let mut inner = self.lock();
            inner.state = JobState::Failed;
            inner.failure = Some(reason.into());
            inner.finished_at = Some((self.clock)());
            inner.payload = None;
        }
        self.announce(JobState::Failed);
    }

    /// Withdraws a job that has not started.
    ///
    /// Returns false if it was already printing or finished, which the caller should report as a
    /// conflict rather than a success.
    pub fn cancel(self: &Arc<Self>) -> bool {
        {
            let mut inner = self.lock();
            if inner.state != JobState::Queued {
                return false;
            }
            inner.state = JobState::Cancelled;
            inner.finished_at = Some((self.clock)());
            inner.payload = None;
        }
        self.announce(JobState::Cancelled);
        true
    }

    /// A poisoned lock is still usable: every write under it leaves the fields consistent.
    fn lock(&self) -> MutexGuard<'_, Mutable> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn announce(self: &Arc<Self>, reached: JobState) {
        (self.listener)(self, reached);
    }
}

impl fmt::Debug for PrintJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PrintJob[{} {} {:?}]",
            self.id,
            self.device,
            self.state()
        )
    }
}
