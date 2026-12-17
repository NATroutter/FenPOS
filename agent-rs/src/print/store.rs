//! Holds job records in memory and bounds how many survive.
//!
//! Deliberately not persistent. A receipt printer is a physical device, and a job resurrected
//! after a restart would print something the customer stopped waiting for long ago. Losing
//! pending work on restart is the safer failure.
//!
//! Two independent bounds keep memory finite: records expire after a retention period, and a
//! hard cap drops the oldest finished records when a client creates jobs faster than they
//! expire. Neither bound ever removes a job that has not finished, because that record is the
//! only evidence that work is outstanding.
//!
//! Lock order: the `jobs` map lock may be held while taking a single job's lock, never the other
//! way round. The `seen`, `listener` and `settings` locks are leaves and are never held together
//! with another lock. Listeners run with none of them held.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, TimeDelta, Utc};
use rand::TryRng;
use rand::rngs::SysRng;

use crate::print::CompiledJob;
use crate::print::job::{Clock, JobListener, PrintJob};
use crate::print::settings::JobSettings;

/// Identifier length in hex characters. Short enough to read aloud from a console, while 4.3
/// billion values make reuse within a retention window a non-issue.
const ID_LENGTH: usize = 8;

/// How many job identifiers are remembered for deduplication.
///
/// Separate from the records because the two answer different questions with different
/// lifetimes. A record is what the panel reads and is meant to expire: retention and the record
/// cap both drop it, and the server sets both. An identity is what makes a repeat dispatch
/// recognisable, and forgetting one means printing a receipt twice. Ten thousand identifiers of
/// at most 64 characters is a megabyte or two, and at a thousand receipts a day it is ten days
/// of deduplication, far longer than any retry a link could produce.
const MAX_SEEN_IDS: usize = 10_000;

/// Identifiers the agent has accepted, oldest forgotten first.
#[derive(Default)]
struct SeenIds {
    ids: HashSet<String>,
    order: VecDeque<String>,
}

impl SeenIds {
    /// Records `id`, returning false if it was already known.
    fn insert(&mut self, id: &str) -> bool {
        if !self.ids.insert(id.to_string()) {
            return false;
        }
        self.order.push_back(id.to_string());
        if self.order.len() > MAX_SEEN_IDS
            && let Some(oldest) = self.order.pop_front()
        {
            self.ids.remove(&oldest);
        }
        true
    }
}

/// In-memory job records, with retention, a record cap and dispatch deduplication.
pub struct JobStore {
    jobs: Mutex<Records>,
    seen: Mutex<SeenIds>,
    clock: Clock,
    /// Notified on every state change. Set once the link exists, which is after construction
    /// and while queue workers may already be running.
    listener: Mutex<JobListener>,
    /// Retention and cap. Replaced by a config sync after construction.
    settings: Mutex<JobSettings>,
}

impl JobStore {
    /// Creates an empty store.
    pub fn new(settings: JobSettings, clock: Clock) -> JobStore {
        JobStore {
            jobs: Mutex::new(Records::default()),
            seen: Mutex::new(SeenIds::default()),
            clock,
            listener: Mutex::new(Arc::new(|_, _| {})),
            settings: Mutex::new(settings),
        }
    }

    /// Sets who is told about state changes.
    ///
    /// Applies to jobs created from now on. Jobs already in flight keep the listener they were
    /// created with, which is what makes this safe to call while the queues are running.
    ///
    /// The listener must not panic: the panic would unwind through a queue worker and stop that
    /// queue for every job behind it.
    pub fn listener(&self, listener: JobListener) {
        *lock(&self.listener) = listener;
    }

    /// Replaces the retention and cap settings.
    ///
    /// The new cap is enforced on the next write rather than immediately, so a config sync never
    /// deletes records while a console command is reading them.
    pub fn settings(&self, settings: JobSettings) {
        *lock(&self.settings) = settings;
    }

    /// Creates and registers a queued job under a fresh identifier.
    pub fn create(&self, device: &str, compiled: CompiledJob) -> Arc<PrintJob> {
        let listener = lock(&self.listener).clone();
        let max_records = lock(&self.settings).max_records;
        let mut jobs = lock(&self.jobs);
        let id = next_id(&jobs.map);
        let job = PrintJob::new(
            id.clone(),
            device.to_string(),
            compiled,
            self.clock.clone(),
            listener,
        );
        jobs.insert(id, job.clone());
        enforce_cap(&mut jobs, max_records);
        job
    }

    /// Registers a job under an identifier the server assigned, refusing a repeat.
    ///
    /// Nothing else on this side can tell a fresh dispatch from a second copy of one already
    /// printed, so a repeat is checked for rather than assumed away. Returning `None` rather than
    /// an error keeps the caller simple: a duplicate is something this boundary absorbs.
    pub fn adopt(&self, id: &str, device: &str, compiled: CompiledJob) -> Option<Arc<PrintJob>> {
        if !lock(&self.seen).insert(id) {
            return None;
        }
        let listener = lock(&self.listener).clone();
        let max_records = lock(&self.settings).max_records;
        let job = PrintJob::new(
            id.to_string(),
            device.to_string(),
            compiled,
            self.clock.clone(),
            listener,
        );
        let mut jobs = lock(&self.jobs);
        if jobs.map.contains_key(id) {
            return None;
        }
        jobs.insert(id.to_string(), job.clone());
        enforce_cap(&mut jobs, max_records);
        Some(job)
    }

    /// Looks up a job, which is gone once evicted.
    pub fn find(&self, id: &str) -> Option<Arc<PrintJob>> {
        lock(&self.jobs).map.get(id).map(|e| e.job.clone())
    }

    /// The jobs belonging to one device, newest first.
    pub fn for_device(&self, device: &str) -> Vec<Arc<PrintJob>> {
        newest_first(
            lock(&self.jobs)
                .map
                .values()
                .filter(|e| e.job.device() == device),
        )
    }

    /// Every job, newest first.
    pub fn all(&self) -> Vec<Arc<PrintJob>> {
        newest_first(lock(&self.jobs).map.values())
    }

    /// Removes finished jobs older than the retention period.
    ///
    /// Public so a scheduler can drive it and tests can assert on it directly.
    pub fn evict_expired(&self) {
        let retention = lock(&self.settings).retention;
        let retention = TimeDelta::from_std(retention).unwrap_or(TimeDelta::MAX);
        let cutoff: DateTime<Utc> = (self.clock)()
            .checked_sub_signed(retention)
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        // A job sets its finish time only on complete, fail and cancel, so a value there is
        // exactly equivalent to the job being final.
        lock(&self.jobs)
            .map
            .retain(|_, e| !matches!(e.job.finished_at(), Some(at) if at < cutoff));
    }

    /// How many records are currently held.
    pub fn size(&self) -> usize {
        lock(&self.jobs).map.len()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A held record and the order it arrived in, which breaks ties between equal timestamps.
struct Entry {
    seq: u64,
    job: Arc<PrintJob>,
}

#[derive(Default)]
struct Records {
    map: HashMap<String, Entry>,
    next_seq: u64,
}

impl Records {
    fn insert(&mut self, id: String, job: Arc<PrintJob>) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.map.insert(id, Entry { seq, job });
    }
}

fn newest_first<'a>(entries: impl Iterator<Item = &'a Entry>) -> Vec<Arc<PrintJob>> {
    let mut found: Vec<&Entry> = entries.collect();
    found.sort_by_key(|e| std::cmp::Reverse((e.job.submitted_at(), e.seq)));
    found.into_iter().map(|e| e.job.clone()).collect()
}

/// Drops the oldest finished records until the store is back within its cap.
///
/// Unfinished jobs are skipped entirely, so a device with a long backlog is never silently
/// forgotten. The cap is a bound on history, not on outstanding work.
fn enforce_cap(records: &mut Records, max_records: u32) {
    let excess = records.map.len().saturating_sub(max_records as usize);
    if excess == 0 {
        return;
    }
    let mut finished: Vec<&Entry> = records
        .map
        .values()
        .filter(|e| e.job.is_terminal())
        .collect();
    finished.sort_by_key(|e| (e.job.submitted_at(), e.seq));
    let doomed: Vec<String> = finished
        .into_iter()
        .take(excess)
        .map(|e| e.job.id().to_string())
        .collect();
    for id in doomed {
        records.map.remove(&id);
    }
}
/// Generates an identifier not currently in use.
///
/// Retries on collision rather than assuming uniqueness: with retention holding hundreds of
/// records the birthday bound is small but not zero, and a duplicate would silently overwrite
/// another job's record.
fn next_id(jobs: &HashMap<String, Entry>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; ID_LENGTH / 2];
    loop {
        SysRng
            .try_fill_bytes(&mut bytes)
            .expect("the operating system random source is unavailable");
        let candidate: String = bytes
            .iter()
            .flat_map(|b| [HEX[(b >> 4) as usize], HEX[(b & 0x0f) as usize]])
            .map(char::from)
            .collect();
        if !jobs.contains_key(&candidate) {
            return candidate;
        }
    }
}
