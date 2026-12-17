//! Ties the compile pipeline, the job store and the per-device queues together.
//!
//! Exists so the console and the link dispatcher share one behaviour rather than each assembling
//! the pieces themselves. Printing from the console and printing a job the server dispatched must
//! not be able to drift apart.
//!
//! Locking: `queues` guards the map and is only ever held briefly. Waiting for a queue to drain
//! happens with it released, because draining cancels jobs and a job's listener may well ask this
//! service for a queue. `reconcile` serialises `start`, `apply_devices` and `shutdown` across
//! those waits, so a queue built to replace another is never started while its predecessor may
//! still be writing to the same printer.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::device::settings::Device;
use crate::logging;
use crate::markup::images::ImageResolver;
use crate::print::CompiledJob;
use crate::print::compiler::{self, PrintRequestError};
use crate::print::job::{Clock, PrintJob};
use crate::print::queue::{PrintQueue, QueueRejected};
use crate::print::settings::JobSettings;
use crate::print::store::JobStore;
use crate::serial::port::PrinterPort;
use crate::util::text::safe;

/// Supplies the port for a device, or `None` if no such device exists.
///
/// Taken as a function rather than as the serial connection manager so the service can be
/// assembled over fake ports. That is what allows the print path to be exercised end to end, job
/// in and job record out, without a serial device attached.
pub type PortLookup = Arc<dyn Fn(&str) -> Option<Arc<dyn PrinterPort>> + Send + Sync>;

/// The device is known but has no queue, which means no port was registered for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoQueue {
    device: String,
}

impl NoQueue {
    /// The code a caller reports for a device that cannot take jobs on this agent.
    pub const CODE: &'static str = "unknown_device";

    pub fn device(&self) -> &str {
        &self.device
    }
}

impl fmt::Display for NoQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "No queue for device {}", self.device)
    }
}

impl std::error::Error for NoQueue {}

/// Why a console request was not queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitError {
    /// The body cannot be printed as given.
    Request(PrintRequestError),
    /// The device cannot accept work right now.
    Rejected(QueueRejected),
    /// The device has no queue on this agent.
    NoQueue(NoQueue),
}

impl SubmitError {
    /// The stable machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            SubmitError::Request(e) => e.code,
            SubmitError::Rejected(e) => e.code,
            SubmitError::NoQueue(_) => NoQueue::CODE,
        }
    }
}

impl fmt::Display for SubmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SubmitError::Request(e) => e.fmt(f),
            SubmitError::Rejected(e) => e.fmt(f),
            SubmitError::NoQueue(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for SubmitError {}

impl From<PrintRequestError> for SubmitError {
    fn from(e: PrintRequestError) -> Self {
        SubmitError::Request(e)
    }
}

impl From<QueueRejected> for SubmitError {
    fn from(e: QueueRejected) -> Self {
        SubmitError::Rejected(e)
    }
}

impl From<NoQueue> for SubmitError {
    fn from(e: NoQueue) -> Self {
        SubmitError::NoQueue(e)
    }
}

/// Why a server-compiled job was not queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcceptError {
    /// The device cannot accept work right now. The job record was failed with this message.
    Rejected(QueueRejected),
    /// The device has no queue on this agent. No record was kept.
    NoQueue(NoQueue),
}

impl AcceptError {
    /// The stable machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            AcceptError::Rejected(e) => e.code,
            AcceptError::NoQueue(_) => NoQueue::CODE,
        }
    }
}

impl fmt::Display for AcceptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AcceptError::Rejected(e) => e.fmt(f),
            AcceptError::NoQueue(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for AcceptError {}

impl From<QueueRejected> for AcceptError {
    fn from(e: QueueRejected) -> Self {
        AcceptError::Rejected(e)
    }
}

impl From<NoQueue> for AcceptError {
    fn from(e: NoQueue) -> Self {
        AcceptError::NoQueue(e)
    }
}

#[derive(Default)]
struct Queues {
    /// In the order devices first appeared, which is the order they are started and stopped.
    by_device: Vec<(String, Arc<PrintQueue>)>,
    /// Whether `start` has run, and therefore whether a new queue starts on arrival.
    started: bool,
}

impl Queues {
    fn get(&self, name: &str) -> Option<Arc<PrintQueue>> {
        self.by_device
            .iter()
            .find(|(device, _)| device == name)
            .map(|(_, queue)| queue.clone())
    }

    /// Puts `queue` in place of the device's current one, returning the one it replaced.
    fn replace(&mut self, name: &str, queue: Arc<PrintQueue>) -> Option<Arc<PrintQueue>> {
        match self.by_device.iter_mut().find(|(device, _)| device == name) {
            Some((_, slot)) => Some(std::mem::replace(slot, queue)),
            None => {
                self.by_device.push((name.to_string(), queue));
                None
            }
        }
    }

    fn all(&self) -> Vec<Arc<PrintQueue>> {
        self.by_device
            .iter()
            .map(|(_, queue)| queue.clone())
            .collect()
    }
}

/// The print path shared by the console and the link.
pub struct PrintService {
    /// Retention, cap and shutdown grace. Replaced by a `config.sync`, which arrives after
    /// construction and while queues may already be running.
    settings: Mutex<JobSettings>,
    jobs: JobStore,
    ports: PortLookup,
    queues: Mutex<Queues>,
    reconcile: Mutex<()>,
}

impl PrintService {
    /// Creates a service holding no queues. Queues appear only once
    /// [`PrintService::apply_devices`] runs against a device set the server has pushed.
    ///
    /// Job state changes reach the listener set with [`JobStore::listener`] on
    /// [`PrintService::jobs`]. That listener runs on queue worker threads and on whichever thread
    /// cancels or fails a job, and it must not panic: the panic would unwind through a queue
    /// worker and stop that queue for every job behind it.
    pub fn new(settings: JobSettings, ports: PortLookup, clock: Clock) -> PrintService {
        PrintService {
            settings: Mutex::new(settings),
            jobs: JobStore::new(settings, clock),
            ports,
            queues: Mutex::new(Queues::default()),
            reconcile: Mutex::new(()),
        }
    }

    /// Replaces the job settings, here and in the store behind this service.
    ///
    /// A queue already shutting down keeps the grace period it started with. Re-reading it
    /// mid-teardown would mean a queue whose deadline moved while it was waiting.
    pub fn settings(&self, settings: JobSettings) {
        *lock(&self.settings) = settings;
        self.jobs.settings(settings);
    }

    /// Starts every queue that exists, and marks later arrivals to start on creation.
    pub fn start(&self) {
        let _reconciling = lock(&self.reconcile);
        let queues = {
            let mut queues = lock(&self.queues);
            queues.started = true;
            queues.all()
        };
        for queue in &queues {
            queue.start();
        }
        logging::info(&format!(
            "Print queues started for {} device(s)",
            queues.len()
        ));
    }

    /// Brings the queues into line with the device set.
    ///
    /// Must run after the serial layer has applied the same set, because a queue is built around
    /// the port that layer owns. A queue whose device is unchanged is left alone, so a
    /// `config.sync` that changes nothing does not discard work already waiting to print. A queue
    /// is rebuilt only when its port instance or its depth changed.
    ///
    /// Removing a device drains its queue within the shutdown grace rather than dropping it: the
    /// operator deleted a printer from the panel, which says nothing about the receipt already
    /// halfway through it. A replacement queue starts only once its predecessor has drained, so
    /// two workers never write to one printer at the same time within the grace.
    pub fn apply_devices(&self, devices: &[Device]) {
        let _reconciling = lock(&self.reconcile);
        let grace = lock(&self.settings).shutdown_grace;
        let resolved: Vec<(&Device, Option<Arc<dyn PrinterPort>>)> = devices
            .iter()
            .map(|device| (device, (self.ports)(&device.name)))
            .collect();

        let mut retired = Vec::new();
        let mut fresh = Vec::new();
        let started = {
            let mut queues = lock(&self.queues);
            queues.by_device.retain(|(name, queue)| {
                let wanted = devices.iter().any(|device| device.name == *name);
                if !wanted {
                    retired.push(queue.clone());
                }
                wanted
            });

            for (device, port) in resolved {
                let Some(port) = port else {
                    // The serial layer reconciles first, so this means the two disagree about
                    // what exists. That is a bug rather than a missing printer, and one that
                    // would otherwise surface much later as a job that never prints.
                    logging::error(&format!(
                        "No port registered for device {}; it will not accept jobs",
                        safe(&device.name)
                    ));
                    continue;
                };
                let depth = device.limits.max_queue_depth as usize;
                if depth == 0 {
                    logging::error(&format!(
                        "Device {} has a queue depth of 0, so it will not accept jobs",
                        safe(&device.name)
                    ));
                    continue;
                }

                let current = queues
                    .get(&device.name)
                    .filter(|queue| same_port(queue.port(), &port) && queue.capacity() == depth);
                let queue = match current {
                    Some(queue) => queue,
                    None => {
                        let queue = Arc::new(PrintQueue::new(port, depth));
                        if let Some(old) = queues.replace(&device.name, queue.clone()) {
                            retired.push(old);
                        }
                        fresh.push(queue.clone());
                        queue
                    }
                };
                apply_pause(&queue, device.paused);
            }
            queues.started
        };

        for queue in retired {
            queue.shutdown(grace);
        }
        if started {
            for queue in fresh {
                queue.start();
            }
        }
    }

    /// Compiles a console request body and queues it for printing.
    ///
    /// `images` is a resolver built for this one compile, usually with
    /// [`crate::print::images::for_device`]. It is a point-in-time view, so the service never
    /// keeps one. The test page decides whether to write its image tag by asking a resolver, and
    /// that answer is only worth anything if this compile asks the same one.
    ///
    /// A record the queue refuses is cancelled, so the panel never shows a job that is
    /// permanently queued. A device with no queue keeps no record at all.
    pub fn submit(
        &self,
        device: &Device,
        body: &str,
        images: &dyn ImageResolver,
    ) -> Result<Arc<PrintJob>, SubmitError> {
        let compiled = compiler::compile(body, device, images)?;
        let queue = self.queue(&device.name)?;
        let job = self.jobs.create(&device.name, compiled);
        if let Err(rejected) = queue.submit(job.clone()) {
            job.cancel();
            return Err(rejected.into());
        }
        Ok(job)
    }

    /// Queues a job the server already compiled, under the server's identifier.
    ///
    /// Sharing the identifier is what lets both sides talk about the same job and what makes the
    /// duplicate check possible. A dispatch can arrive twice, as a retry after a close the server
    /// did not see acknowledged or a spool replayed on reconnect, and printing a receipt twice
    /// costs whoever is holding the paper. A repeat returns `Ok(None)`.
    ///
    /// A queue that refuses the job fails it rather than cancelling it. Cancelled means an
    /// operator withdrew it. This job was accepted and then could not be taken, which the panel
    /// should show as a failure with the reason attached.
    pub fn accept(
        &self,
        device: &Device,
        job_id: &str,
        compiled: CompiledJob,
    ) -> Result<Option<Arc<PrintJob>>, AcceptError> {
        let queue = self.queue(&device.name)?;
        let Some(job) = self.jobs.adopt(job_id, &device.name, compiled) else {
            return Ok(None);
        };
        if let Err(rejected) = queue.submit(job.clone()) {
            job.fail(rejected.message.clone());
            return Err(rejected.into());
        }
        Ok(Some(job))
    }

    /// The queue for a device.
    pub fn queue(&self, device: &str) -> Result<Arc<PrintQueue>, NoQueue> {
        self.find_queue(device).ok_or_else(|| NoQueue {
            device: device.to_string(),
        })
    }

    /// The queue for a device, or `None` if there is none.
    pub fn find_queue(&self, device: &str) -> Option<Arc<PrintQueue>> {
        lock(&self.queues).get(device)
    }

    pub fn jobs(&self) -> &JobStore {
        &self.jobs
    }

    /// Removes job records that have outlived their retention period.
    pub fn evict_expired_jobs(&self) {
        self.jobs.evict_expired();
    }

    /// Stops every queue, cancelling work that has not started.
    ///
    /// `grace` is how long each queue waits for its in-flight job.
    pub fn shutdown(&self, grace: Duration) {
        let _reconciling = lock(&self.reconcile);
        let queues = lock(&self.queues).all();
        for queue in queues {
            queue.shutdown(grace);
        }
        logging::info("Print queues stopped");
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether two handles are the same port instance.
///
/// Compares the data pointers only. Comparing the whole trait object pointer would also compare
/// vtable addresses, which can differ for one type across codegen units.
fn same_port(a: &Arc<dyn PrinterPort>, b: &Arc<dyn PrinterPort>) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b))
}

/// Aligns a queue with the paused flag the panel set, without logging a no-op change.
fn apply_pause(queue: &PrintQueue, paused: bool) {
    if queue.is_paused() == paused {
        return;
    }
    if paused {
        queue.pause();
    } else {
        queue.resume();
    }
}
