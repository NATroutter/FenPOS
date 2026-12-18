//! The print queue, driven against a fake port so ordering, capacity, pausing and failure
//! handling are asserted without hardware.
//!
//! The worker is started explicitly, which lets a test stage jobs first and then release them.
//! Shutdown races use a fake write that blocks until the test lets it go, so no test relies on a
//! sleep to line threads up. The only timed waits are the negative assertions: proving something
//! does not happen requires giving it the chance to.

mod support;

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use chrono::Utc;

use fenpos_agent::enums::{ConnectionStatus, JobState};
use fenpos_agent::print::CompiledJob;
use fenpos_agent::print::job::PrintJob;
use fenpos_agent::print::queue::{PrintQueue, QueueRejected};
use fenpos_agent::print::settings::JobSettings;
use fenpos_agent::print::store::JobStore;

use support::fake_printer::FakePrinterPort;

/// Generous upper bound for work that should complete almost instantly.
const AWAIT: Duration = Duration::from_secs(5);

/// Window in which a job that must not print is given the opportunity to.
const NEGATIVE_WINDOW: Duration = Duration::from_millis(250);

struct Fixture {
    store: JobStore,
    port: Arc<FakePrinterPort>,
    queue: Option<PrintQueue>,
}

impl Fixture {
    fn new(expected_writes: usize, capacity: usize) -> Fixture {
        let port = FakePrinterPort::new(expected_writes);
        let queue = PrintQueue::new(port.clone(), capacity);
        Fixture {
            store: JobStore::new(
                JobSettings {
                    retention: Duration::from_secs(600),
                    max_records: 500,
                    shutdown_grace: Duration::from_secs(5),
                },
                Arc::new(Utc::now),
            ),
            port,
            queue: Some(queue),
        }
    }

    fn queue(&self) -> &PrintQueue {
        self.queue.as_ref().expect("the queue was shut down")
    }

    fn submit(&self, marker: u8) -> Result<Arc<PrintJob>, QueueRejected> {
        let job = self.store.create(
            "fake",
            CompiledJob {
                payload: vec![marker],
                lines: 1,
            },
        );
        self.queue().submit(job.clone())?;
        Ok(job)
    }

    /// Shuts the queue down and forgets it, so the teardown does not do it again.
    fn shutdown(&mut self, grace: Duration) {
        if let Some(queue) = self.queue.take() {
            queue.shutdown(grace);
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.port.release_writes();
        self.shutdown(Duration::from_secs(2));
    }
}

/// Waits for the state change the worker applies just after its write returns.
fn await_terminal(job: &PrintJob) {
    let deadline = Instant::now() + AWAIT;
    while !job.is_terminal() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    assert!(
        job.is_terminal(),
        "job should have reached a terminal state"
    );
}

#[test]
fn prints_submitted_jobs_in_order() {
    let f = Fixture::new(3, 10);

    f.submit(1).unwrap();
    f.submit(2).unwrap();
    f.submit(3).unwrap();
    f.queue().start();

    assert!(f.port.await_writes(AWAIT), "all three jobs should print");
    assert_eq!(f.port.writes(), vec![vec![1], vec![2], vec![3]]);
}

#[test]
fn marks_a_job_completed_once_written() {
    let f = Fixture::new(1, 10);

    let job = f.submit(1).unwrap();
    f.queue().start();

    assert!(f.port.await_writes(AWAIT));
    await_terminal(&job);
    assert_eq!(job.state(), JobState::Completed);
    assert!(job.started_at().is_some());
    assert!(job.finished_at().is_some());
}

#[test]
fn marks_a_job_failed_when_the_write_fails() {
    let f = Fixture::new(1, 10);
    f.port.fail_writes();

    let job = f.submit(1).unwrap();
    f.queue().start();

    assert!(f.port.await_writes(AWAIT));
    await_terminal(&job);
    assert_eq!(job.state(), JobState::Failed);
    assert_eq!(job.error().as_deref(), Some("fake failure"));
}

/// One failed job must not stop the device: the next job is attempted normally.
#[test]
fn keeps_printing_after_a_job_fails() {
    let f = Fixture::new(2, 10);
    f.port.fail_writes();

    let failing = f.submit(1).unwrap();
    let following = f.submit(2).unwrap();
    f.queue().start();

    assert!(f.port.await_writes(AWAIT));
    await_terminal(&failing);
    await_terminal(&following);
    assert_eq!(failing.state(), JobState::Failed);
    assert_eq!(following.state(), JobState::Failed);
}

#[test]
fn rejects_submission_when_the_queue_is_full() {
    let f = Fixture::new(1, 2);

    f.submit(1).unwrap();
    f.submit(2).unwrap();

    let refused = f.submit(3).unwrap_err();
    assert_eq!(refused.code, QueueRejected::QUEUE_FULL);
    assert_eq!(refused.code, "queue_full");
    assert_eq!(refused.message, "Device fake already has 2 jobs waiting");
}

/// A paused device refuses new work rather than accumulating it, so an operator who paused to
/// clear a jam does not find a backlog waiting when they resume.
#[test]
fn rejects_submission_while_paused() {
    let f = Fixture::new(1, 10);
    f.queue().pause();

    let refused = f.submit(1).unwrap_err();
    assert_eq!(refused.code, QueueRejected::DEVICE_PAUSED);
    assert_eq!(refused.code, "device_paused");
    assert_eq!(refused.message, "Device fake is paused");
}

#[test]
fn rejects_submission_when_the_device_is_not_open() {
    let f = Fixture::new(1, 10);
    f.port.set_status(ConnectionStatus::NoDevice);

    let refused = f.submit(1).unwrap_err();
    assert_eq!(refused.code, QueueRejected::DEVICE_UNAVAILABLE);
    assert_eq!(refused.code, "device_unavailable");
    assert_eq!(refused.message, "Device fake is Device not found");
}

#[test]
fn a_paused_queue_holds_already_accepted_jobs_until_resumed() {
    let f = Fixture::new(1, 10);

    f.submit(1).unwrap();
    f.queue().pause();
    f.queue().start();

    assert!(
        !f.port.await_writes(NEGATIVE_WINDOW),
        "must not print while paused"
    );
    assert_eq!(
        f.queue().depth(),
        1,
        "the job stays queued rather than being dropped"
    );

    f.queue().resume();
    assert!(f.port.await_writes(AWAIT), "must print once resumed");
}

#[test]
fn a_cancelled_job_is_never_printed() {
    let f = Fixture::new(1, 10);

    let cancelled = f.submit(1).unwrap();
    let wanted = f.submit(2).unwrap();
    assert!(cancelled.cancel());
    f.queue().start();

    assert!(f.port.await_writes(AWAIT));
    await_terminal(&wanted);
    assert_eq!(
        f.port.writes(),
        vec![vec![2]],
        "only the surviving job should print"
    );
    assert_eq!(cancelled.state(), JobState::Cancelled);
}

#[test]
fn clear_cancels_every_queued_job() {
    let f = Fixture::new(1, 10);

    let first = f.submit(1).unwrap();
    let second = f.submit(2).unwrap();

    assert_eq!(f.queue().clear(), 2);
    assert_eq!(first.state(), JobState::Cancelled);
    assert_eq!(second.state(), JobState::Cancelled);
    assert_eq!(f.queue().depth(), 0);
}

/// Restarting must not resurrect work: a receipt printed hours after it was requested is worse
/// than one never printed.
#[test]
fn shutdown_cancels_queued_jobs() {
    let mut f = Fixture::new(1, 10);

    let job = f.submit(1).unwrap();
    f.shutdown(Duration::from_secs(2));

    assert_eq!(job.state(), JobState::Cancelled);
}

#[test]
fn submission_after_shutdown_is_refused() {
    let f = Fixture::new(1, 10);
    f.queue().shutdown(Duration::from_secs(2));

    let refused = f.submit(1).unwrap_err();
    assert_eq!(refused.code, QueueRejected::DEVICE_UNAVAILABLE);
    assert_eq!(refused.message, "Device fake is shutting down");
}

// -------------------------------------------------------------------------------------------
// The thread, shutdown with a job in flight, and the queue's accessors.
// -------------------------------------------------------------------------------------------

#[test]
fn the_worker_thread_is_named_after_the_device() {
    let port = FakePrinterPort::named("kitchen", 1);
    let queue = PrintQueue::new(port.clone(), 10);
    let store = JobStore::new(JobSettings::DEFAULTS, Arc::new(Utc::now));
    queue
        .submit(store.create(
            "kitchen",
            CompiledJob {
                payload: vec![1],
                lines: 1,
            },
        ))
        .unwrap();

    queue.start();

    assert!(port.await_writes(AWAIT));
    assert_eq!(
        port.writer_threads(),
        vec![Some("fenpos-agent-printer-kitchen".to_string())]
    );
    queue.shutdown(Duration::from_secs(2));
}

/// A serial write cannot be interrupted, so a job still being written when the grace runs out
/// has an unknown outcome. Claiming success would be a guess.
#[test]
fn shutdown_fails_a_job_still_being_written_once_the_grace_runs_out() {
    let f = Fixture::new(1, 10);
    f.port.hold_writes();
    let job = f.submit(1).unwrap();
    f.queue().start();
    assert!(f.port.await_writes_entered(1, AWAIT));

    f.queue().shutdown(Duration::from_millis(50));

    assert_eq!(job.state(), JobState::Failed);
    assert_eq!(
        job.error().as_deref(),
        Some("Shutdown while printing; outcome unknown")
    );

    // The write finishing afterwards must not overwrite the failure with a success. A second
    // shutdown waits for the worker to exit, which it does only after settling with the write.
    f.port.release_writes();
    assert!(f.port.await_writes_returned(1, AWAIT));
    f.queue().shutdown(AWAIT);
    assert_eq!(job.state(), JobState::Failed);
}

#[test]
fn shutdown_lets_an_in_flight_job_finish_within_the_grace() {
    let f = Arc::new(Fixture::new(1, 10));
    f.port.hold_writes();
    let job = f.submit(1).unwrap();
    f.queue().start();
    assert!(f.port.await_writes_entered(1, AWAIT));

    let stopping = {
        let f = f.clone();
        thread::spawn(move || f.queue().shutdown(AWAIT))
    };
    f.port.release_writes();
    stopping.join().unwrap();

    assert_eq!(job.state(), JobState::Completed);
}

#[test]
fn shutdown_unpauses_the_queue() {
    let f = Fixture::new(1, 10);
    f.queue().pause();

    f.queue().shutdown(Duration::from_secs(2));

    assert!(!f.queue().is_paused());
}

#[test]
fn start_after_shutdown_prints_nothing() {
    let f = Fixture::new(1, 10);
    f.submit(1).unwrap();
    f.queue().shutdown(Duration::from_secs(2));

    f.queue().start();

    assert!(!f.port.await_writes(NEGATIVE_WINDOW));
}

#[test]
fn lists_waiting_jobs_in_printing_order() {
    let f = Fixture::new(1, 10);

    let first = f.submit(1).unwrap();
    let second = f.submit(2).unwrap();

    let pending = f.queue().pending_jobs();
    assert_eq!(pending.len(), 2);
    assert!(Arc::ptr_eq(&pending[0], &first));
    assert!(Arc::ptr_eq(&pending[1], &second));
}

#[test]
fn reports_its_port_and_capacity() {
    let f = Fixture::new(1, 7);

    assert_eq!(f.queue().capacity(), 7);
    assert_eq!(f.queue().port().device_name(), "fake");
}

#[test]
fn an_idle_queue_does_not_poll() {
    let f = Fixture::new(0, 10);
    f.queue().start();

    thread::sleep(Duration::from_secs(1));

    let wakeups = f.queue().idle_wakeups();
    assert!(
        wakeups <= 2,
        "an idle queue woke {wakeups} times in a second"
    );
}

#[test]
fn an_idle_queue_prints_new_work_at_once() {
    let f = Fixture::new(1, 10);
    f.queue().start();
    thread::sleep(Duration::from_millis(300));

    let started = Instant::now();
    let job = f.submit(1).unwrap();

    assert!(f.port.await_writes(Duration::from_millis(500)));
    await_terminal(&job);
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[test]
fn work_held_by_a_pause_prints_the_moment_it_resumes() {
    let f = Fixture::new(1, 10);
    let job = f.submit(1).unwrap();
    f.queue().pause();
    f.queue().start();
    thread::sleep(Duration::from_millis(300));
    assert!(!f.port.await_writes(Duration::from_millis(1)));

    f.queue().resume();

    assert!(f.port.await_writes(Duration::from_millis(500)));
    await_terminal(&job);
}
