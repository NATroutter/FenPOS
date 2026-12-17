//! Ports BackoffTest: the reconnect delay doubles from a second to a minute, jittered either side.
//!
//! The Java tests assert bounds rather than values because the delay is random within a band.
//! The rng is injectable here, so the formula is also pinned exactly at the edges of that band.

use std::collections::HashSet;
use std::time::Duration;

use fenpos_agent::link::backoff::Backoff;

/// The jitter band, as a fraction either side of the computed delay.
const JITTER: f64 = 0.2;

fn assert_within_jitter(expected: Duration, actual: Duration) {
    let millis = expected.as_millis() as f64;
    let lower = (millis * (1.0 - JITTER)) as u128 - 1;
    let upper = (millis * (1.0 + JITTER)) as u128 + 1;
    let got = actual.as_millis();
    assert!(
        got >= lower && got <= upper,
        "expected roughly {expected:?} but got {actual:?}"
    );
}

fn constant(value: f64) -> Backoff {
    Backoff::new(move || value)
}

#[test]
fn starts_around_one_second() {
    assert_within_jitter(Duration::from_secs(1), Backoff::default().next_delay());
}

#[test]
fn doubles_until_it_reaches_the_ceiling() {
    let mut backoff = Backoff::default();

    assert_within_jitter(Duration::from_secs(1), backoff.next_delay());
    assert_within_jitter(Duration::from_secs(2), backoff.next_delay());
    assert_within_jitter(Duration::from_secs(4), backoff.next_delay());
    assert_within_jitter(Duration::from_secs(8), backoff.next_delay());
}

#[test]
fn holds_at_a_minute_rather_than_growing_forever() {
    let mut backoff = Backoff::default();
    for _ in 0..40 {
        backoff.next_delay();
    }

    assert_within_jitter(Duration::from_secs(60), backoff.next_delay());
}

#[test]
fn never_returns_a_non_positive_delay() {
    let mut backoff = Backoff::default();
    for _ in 0..100 {
        assert!(backoff.next_delay() >= Duration::from_millis(1));
    }
}

#[test]
fn spreads_delays_so_agents_do_not_retry_in_lockstep() {
    let mut observed = HashSet::new();
    for _ in 0..50 {
        let mut backoff = Backoff::default();
        backoff.next_delay();
        backoff.next_delay();
        observed.insert(backoff.next_delay().as_millis());
    }

    assert!(
        observed.len() > 5,
        "expected jittered delays to differ, saw {} distinct values",
        observed.len()
    );
}

#[test]
fn returns_to_the_start_after_a_connection_succeeds() {
    let mut backoff = Backoff::default();
    backoff.next_delay();
    backoff.next_delay();
    backoff.next_delay();

    backoff.reset();

    assert_eq!(backoff.attempts(), 0);
    assert_within_jitter(Duration::from_secs(1), backoff.next_delay());
}

#[test]
fn counts_attempts_since_the_last_success() {
    let mut backoff = Backoff::default();
    backoff.next_delay();
    backoff.next_delay();

    assert_eq!(backoff.attempts(), 2);
}

#[test]
fn the_lowest_draw_takes_the_whole_spread_off() {
    let mut backoff = constant(0.0);

    assert_eq!(backoff.next_delay(), Duration::from_millis(800));
    assert_eq!(backoff.next_delay(), Duration::from_millis(1600));
    assert_eq!(backoff.next_delay(), Duration::from_millis(3200));
}

#[test]
fn the_highest_draw_adds_the_whole_spread() {
    let mut backoff = constant(0.999_999_999);

    assert_eq!(backoff.next_delay(), Duration::from_millis(1200));
    assert_eq!(backoff.next_delay(), Duration::from_millis(2400));
}

#[test]
fn a_middle_draw_lands_on_the_computed_delay() {
    // 200 ms of spread either side is 401 possible values, and half of 401 floors to 200.
    assert_eq!(constant(0.5).next_delay(), Duration::from_millis(1000));
}

#[test]
fn the_ceiling_is_jittered_too() {
    let mut low = constant(0.0);
    let mut high = constant(0.999_999_999);
    for _ in 0..10 {
        low.next_delay();
        high.next_delay();
    }

    assert_eq!(low.next_delay(), Duration::from_millis(48_000));
    assert_eq!(high.next_delay(), Duration::from_millis(72_000));
}

#[test]
fn the_shift_is_capped_so_a_long_outage_cannot_overflow() {
    let mut backoff = constant(0.5);
    for _ in 0..10_000 {
        backoff.next_delay();
    }

    assert_eq!(backoff.next_delay(), Duration::from_millis(60_000));
    assert_eq!(backoff.attempts(), 10_001);
}

#[test]
fn a_draw_outside_the_unit_interval_stays_inside_the_band() {
    for value in [-5.0, 1.0, 7.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let delay = constant(value).next_delay();
        assert!(
            delay >= Duration::from_millis(800) && delay <= Duration::from_millis(1200),
            "a draw of {value} gave {delay:?}"
        );
    }
}
