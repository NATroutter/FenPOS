//! Ports RawWriteLimitTest: how many raw writes one device will take.
//!
//! A raw write goes straight to the port with no queue, depth cap or ordering, so this bucket is
//! the only thing between a server and a print head on that path.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeDelta, Utc};
use fenpos_agent::link::raw_limit::RawWriteLimit;
use fenpos_agent::print::job::Clock;

struct Harness {
    now: Arc<Mutex<DateTime<Utc>>>,
    limit: RawWriteLimit,
}

impl Harness {
    fn new() -> Harness {
        let now = Arc::new(Mutex::new(
            DateTime::parse_from_rfc3339("2026-09-04T10:00:00Z")
                .expect("instant")
                .with_timezone(&Utc),
        ));
        let read = Arc::clone(&now);
        let clock: Clock = Arc::new(move || *read.lock().expect("clock"));
        Harness {
            now,
            limit: RawWriteLimit::new(clock),
        }
    }

    fn advance(&self, by: TimeDelta) {
        let mut now = self.now.lock().expect("clock");
        *now += by;
    }
}

#[test]
fn allows_a_burst_and_then_refuses() {
    let harness = Harness::new();
    for write in 1..=10 {
        assert!(
            harness.limit.try_acquire("kitchen"),
            "write {write} should be allowed"
        );
    }
    assert!(
        !harness.limit.try_acquire("kitchen"),
        "the eleventh write in one instant exceeds the burst"
    );
}

#[test]
fn refills_over_time() {
    let harness = Harness::new();
    for _ in 0..10 {
        harness.limit.try_acquire("kitchen");
    }
    assert!(!harness.limit.try_acquire("kitchen"));

    harness.advance(TimeDelta::seconds(1));

    // Five a second, so one second buys five.
    for write in 1..=5 {
        assert!(
            harness.limit.try_acquire("kitchen"),
            "write {write} after a second"
        );
    }
    assert!(!harness.limit.try_acquire("kitchen"));
}

#[test]
fn counts_each_device_on_its_own() {
    let harness = Harness::new();
    for _ in 0..10 {
        harness.limit.try_acquire("kitchen");
    }
    assert!(!harness.limit.try_acquire("kitchen"));

    // A printer being hammered must not stop an operator debugging a different one.
    assert!(harness.limit.try_acquire("bar"));
}

#[test]
fn refills_no_further_than_the_burst() {
    let harness = Harness::new();
    harness.limit.try_acquire("kitchen");

    harness.advance(TimeDelta::hours(1));

    for _ in 0..10 {
        assert!(harness.limit.try_acquire("kitchen"));
    }
    assert!(!harness.limit.try_acquire("kitchen"));
}

#[test]
fn a_fifth_of_a_second_buys_one_write() {
    let harness = Harness::new();
    for _ in 0..10 {
        harness.limit.try_acquire("kitchen");
    }

    harness.advance(TimeDelta::milliseconds(199));
    assert!(!harness.limit.try_acquire("kitchen"));

    harness.advance(TimeDelta::milliseconds(1));
    assert!(harness.limit.try_acquire("kitchen"));
    assert!(!harness.limit.try_acquire("kitchen"));
}

/// A clock that is set back, by an operator or a time sync, must not drain the bucket until the
/// clock catches up again.
#[test]
fn a_clock_that_steps_back_takes_nothing_from_the_bucket() {
    let harness = Harness::new();
    assert!(harness.limit.try_acquire("kitchen"));

    harness.advance(TimeDelta::hours(-1));

    for write in 2..=10 {
        assert!(
            harness.limit.try_acquire("kitchen"),
            "write {write} after the clock stepped back"
        );
    }
    assert!(!harness.limit.try_acquire("kitchen"));
    harness.advance(TimeDelta::seconds(1));
    assert!(harness.limit.try_acquire("kitchen"));
}

#[test]
fn a_forgotten_device_starts_with_a_full_bucket() {
    let harness = Harness::new();
    for _ in 0..10 {
        harness.limit.try_acquire("kitchen");
    }
    assert!(!harness.limit.try_acquire("kitchen"));

    harness.limit.forget("kitchen");

    assert!(harness.limit.try_acquire("kitchen"));
}
