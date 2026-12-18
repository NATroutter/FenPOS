//! The job store, plus the job transition rules the store relies on.
//!
//! Time comes from a movable clock, so retention is asserted exactly without sleeping.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};

use fenpos_agent::enums::JobState;
use fenpos_agent::print::CompiledJob;
use fenpos_agent::print::job::{JobListener, PayloadReleased, PrintJob};
use fenpos_agent::print::settings::JobSettings;
use fenpos_agent::print::store::JobStore;

#[derive(Clone)]
struct MovableClock(Arc<Mutex<DateTime<Utc>>>);

impl MovableClock {
    fn new() -> Self {
        let start = DateTime::parse_from_rfc3339("2026-08-17T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        MovableClock(Arc::new(Mutex::new(start)))
    }

    fn advance(&self, amount: Duration) {
        let mut now = self.0.lock().unwrap();
        *now += TimeDelta::from_std(amount).unwrap();
    }

    fn source(&self) -> Arc<dyn Fn() -> DateTime<Utc> + Send + Sync> {
        let shared = self.0.clone();
        Arc::new(move || *shared.lock().unwrap())
    }
}

const MINUTE: Duration = Duration::from_secs(60);
const SECOND: Duration = Duration::from_secs(1);

fn settings(retention: Duration, max_records: u32) -> JobSettings {
    JobSettings {
        retention,
        max_records,
        shutdown_grace: Duration::from_secs(10),
    }
}

fn store(clock: &MovableClock, retention: Duration, max_records: u32) -> JobStore {
    JobStore::new(settings(retention, max_records), clock.source())
}

fn compiled() -> CompiledJob {
    CompiledJob {
        payload: vec![1, 2, 3],
        lines: 1,
    }
}

#[test]
fn stores_and_finds_a_job() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    let job = store.create("kitchen", compiled());

    let found = store.find(job.id()).expect("the job should be stored");
    assert!(Arc::ptr_eq(&job, &found));
}

#[test]
fn generates_distinct_identifiers() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);

    let ids: HashSet<String> = (0..500)
        .map(|_| store.create("kitchen", compiled()).id().to_string())
        .collect();

    assert_eq!(ids.len(), 500, "identifiers must be unique");
}

#[test]
fn identifiers_are_short_hex_strings() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);

    let id = store.create("kitchen", compiled()).id().to_string();
    assert_eq!(id.len(), 8);
    assert!(
        id.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "{id}"
    );
}

#[test]
fn evicts_finished_jobs_once_retention_has_passed() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    let job = store.create("kitchen", compiled());
    job.complete();

    clock.advance(9 * MINUTE);
    store.evict_expired();
    assert!(store.find(job.id()).is_some(), "still inside retention");

    clock.advance(2 * MINUTE);
    store.evict_expired();
    assert!(store.find(job.id()).is_none(), "past retention");
}

#[test]
fn never_evicts_a_job_that_has_not_finished() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    let queued = store.create("kitchen", compiled());

    clock.advance(5 * 60 * MINUTE);
    store.evict_expired();

    assert!(store.find(queued.id()).is_some());
}

#[test]
fn enforces_the_record_cap_by_dropping_oldest_finished_jobs_first() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 3);

    let oldest = store.create("kitchen", compiled());
    oldest.complete();
    clock.advance(SECOND);

    let middle = store.create("kitchen", compiled());
    middle.complete();
    clock.advance(SECOND);

    let newest = store.create("kitchen", compiled());
    newest.complete();
    clock.advance(SECOND);

    store.create("kitchen", compiled());

    assert!(
        store.find(oldest.id()).is_none(),
        "oldest finished job should go first"
    );
    assert!(store.find(middle.id()).is_some());
    assert!(store.find(newest.id()).is_some());
}

#[test]
fn cap_never_drops_an_unfinished_job() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 2);

    let queued = store.create("kitchen", compiled());
    clock.advance(SECOND);
    for _ in 0..5 {
        store.create("kitchen", compiled()).complete();
        clock.advance(SECOND);
    }

    assert!(store.find(queued.id()).is_some());
}

#[test]
fn applies_a_new_record_cap_to_jobs_already_held() {
    let clock = MovableClock::new();
    let store = store(&clock, 60 * MINUTE, 100);
    for _ in 0..20 {
        store.create("printer", compiled()).complete();
    }

    store.settings(settings(60 * MINUTE, 5));
    store.create("printer", compiled());

    assert_eq!(store.all().len(), 5);
}

#[test]
fn lists_jobs_for_one_device_newest_first() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    let first = store.create("kitchen", compiled());
    clock.advance(SECOND);
    let second = store.create("kitchen", compiled());
    clock.advance(SECOND);
    store.create("bar", compiled());

    let kitchen = store.for_device("kitchen");

    assert_eq!(kitchen.len(), 2);
    assert_eq!(kitchen[0].id(), second.id(), "newest first");
    assert_eq!(kitchen[1].id(), first.id());
}

#[test]
fn refuses_a_repeat_of_an_id_whose_record_has_been_evicted() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    store
        .adopt("srv-job-1", "kitchen", compiled())
        .unwrap()
        .complete();

    clock.advance(24 * 60 * MINUTE);
    store.evict_expired();
    assert!(
        store.find("srv-job-1").is_none(),
        "the record should have been evicted"
    );

    assert!(
        store.adopt("srv-job-1", "kitchen", compiled()).is_none(),
        "the id was seen before, so this dispatch must not print again"
    );
}

#[test]
fn refuses_a_repeat_of_an_id_the_record_cap_dropped() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    store
        .adopt("victim", "kitchen", compiled())
        .unwrap()
        .complete();
    store.settings(settings(28 * 24 * 60 * MINUTE, 100));

    for index in 0..200 {
        clock.advance(SECOND);
        store
            .adopt(&format!("filler-{index}"), "kitchen", compiled())
            .unwrap()
            .complete();
    }

    assert!(
        store.find("victim").is_none(),
        "the cap should have dropped the oldest record"
    );
    assert!(store.adopt("victim", "kitchen", compiled()).is_none());
}

#[test]
fn forgets_an_id_once_the_set_is_full() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    store
        .adopt("first", "kitchen", compiled())
        .unwrap()
        .complete();
    for index in 0..10_000 {
        store
            .adopt(&format!("filler-{index}"), "kitchen", compiled())
            .unwrap()
            .complete();
    }

    assert!(
        store.adopt("first", "kitchen", compiled()).is_some(),
        "the oldest id falls out of the set, which is the bound working"
    );
}

#[test]
fn keeps_the_seen_set_at_ten_thousand_after_retention_evicts_the_records() {
    let clock = MovableClock::new();
    let store = store(&clock, MINUTE, 20_000);
    for index in 0..10_000 {
        store
            .adopt(&format!("filler-{index}"), "kitchen", compiled())
            .unwrap()
            .complete();
    }

    clock.advance(MINUTE + MINUTE);
    store.evict_expired();
    assert_eq!(
        store.size(),
        0,
        "retention should have dropped every record"
    );

    assert!(
        store.adopt("filler-9999", "kitchen", compiled()).is_none(),
        "the newest id is still remembered"
    );
    assert!(
        store.adopt("filler-0", "kitchen", compiled()).is_none(),
        "the set still holds all ten thousand ids"
    );
}

#[test]
fn a_listener_hears_every_transition_outside_the_job_lock() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    let heard: Arc<Mutex<Vec<(String, JobState)>>> = Arc::default();
    let sink = heard.clone();
    let listener: JobListener = Arc::new(move |job: &Arc<PrintJob>, state| {
        // Reading the job from inside the callback would deadlock if the lock were still held.
        assert_eq!(job.state(), state);
        sink.lock().unwrap().push((job.id().to_string(), state));
    });
    store.listener(listener);

    let job = store.create("kitchen", compiled());
    assert!(job.begin_printing());
    job.complete();

    let heard = heard.lock().unwrap();
    assert_eq!(
        *heard,
        vec![
            (job.id().to_string(), JobState::Printing),
            (job.id().to_string(), JobState::Completed),
        ]
    );
}

#[test]
fn a_listener_set_later_applies_only_to_jobs_created_after_it() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    let early = store.create("kitchen", compiled());

    let count = Arc::new(Mutex::new(0));
    let counter = count.clone();
    store.listener(Arc::new(move |_, _| *counter.lock().unwrap() += 1));
    let late = store.create("kitchen", compiled());

    early.complete();
    late.complete();
    assert_eq!(*count.lock().unwrap(), 1);
}

#[test]
fn a_new_job_is_queued_with_its_payload_and_sizes() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    let job = store.create("kitchen", compiled());

    assert_eq!(job.state(), JobState::Queued);
    assert_eq!(job.device(), "kitchen");
    assert_eq!(job.lines(), 1);
    assert_eq!(job.byte_count(), 3);
    assert_eq!(&*job.payload().unwrap(), &[1u8, 2, 3][..]);
    assert!(job.finished_at().is_none());
    assert!(job.error().is_none());
}

#[test]
fn the_payload_is_shared_not_copied() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    let compiled = compiled();
    let original = compiled.payload.as_ptr();

    let job = store.create("kitchen", compiled);

    assert_eq!(job.payload().unwrap().as_ptr(), original);
}

#[test]
fn cancel_only_applies_to_a_queued_job() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);

    let queued = store.create("kitchen", compiled());
    assert!(queued.cancel());
    assert_eq!(queued.state(), JobState::Cancelled);
    assert!(queued.finished_at().is_some());
    assert!(!queued.cancel(), "already cancelled");
    assert!(!queued.begin_printing(), "a cancelled job must not print");

    let printing = store.create("kitchen", compiled());
    assert!(printing.begin_printing());
    assert!(!printing.cancel(), "already printing");
    assert_eq!(printing.state(), JobState::Printing);
}

#[test]
fn begin_printing_only_applies_to_a_queued_job() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    let job = store.create("kitchen", compiled());

    assert!(job.begin_printing());
    assert!(!job.begin_printing());
}

#[test]
fn finishing_releases_the_payload_but_keeps_its_size() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);

    let completed = store.create("kitchen", compiled());
    completed.begin_printing();
    clock.advance(SECOND);
    completed.complete();
    assert_eq!(completed.state(), JobState::Completed);
    assert!(completed.finished_at().is_some());
    assert_eq!(completed.payload().unwrap_err(), PayloadReleased);
    assert_eq!(completed.byte_count(), 3);

    let failed = store.create("kitchen", compiled());
    failed.fail("paper out");
    assert_eq!(failed.state(), JobState::Failed);
    assert_eq!(failed.error().as_deref(), Some("paper out"));
    assert!(failed.finished_at().is_some());
    assert!(failed.payload().is_err());

    let cancelled = store.create("kitchen", compiled());
    cancelled.cancel();
    assert!(cancelled.payload().is_err());
}

#[test]
fn timestamps_come_from_the_injected_clock() {
    let clock = MovableClock::new();
    let store = store(&clock, 10 * MINUTE, 500);
    let job = store.create("kitchen", compiled());
    let queued = job.submitted_at();

    clock.advance(5 * SECOND);
    job.complete();

    assert_eq!(job.finished_at().unwrap() - queued, TimeDelta::seconds(5));
}
