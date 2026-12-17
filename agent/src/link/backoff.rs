//! How long to wait before the next connection attempt.
//!
//! Doubles from one second to a minute, then holds. The ceiling matters as much as the growth: a
//! shop whose internet is out overnight should be reconnected within a minute of it returning,
//! not still backed off to an hour.
//!
//! The jitter is not decoration. When a server restarts, every agent it was serving is
//! disconnected in the same instant. Without jitter they would all retry in lockstep, arriving
//! together in waves that grow with the delay, against a server that has just come back up and is
//! at its most fragile. Spreading each delay across a random band breaks the synchronisation.

use std::fmt;
use std::time::Duration;

use rand::TryRng;
use rand::rngs::SysRng;

/// Delay before the first retry, in milliseconds.
const INITIAL_MILLIS: u64 = 1_000;

/// Longest delay between retries, in milliseconds.
const MAXIMUM_MILLIS: u64 = 60_000;

/// Fraction of the computed delay that is randomised, either side of it.
const JITTER: f64 = 0.2;

/// Most doublings applied. Past this the delay is long since at the ceiling, and the cap keeps
/// the shift from overflowing however long an outage runs.
const MAX_SHIFT: u64 = 20;

/// Source of the jitter: a value in `[0, 1)` per call.
type Rng = Box<dyn FnMut() -> f64 + Send>;

/// The reconnect delay sequence. Not shared: the one link thread that reconnects owns it.
pub struct Backoff {
    attempt: u64,
    rng: Rng,
}

impl Backoff {
    /// The real sequence, jittered by `rng`, which returns a value in `[0, 1)` per call.
    ///
    /// A value outside that range is clamped into it, so a faulty source can only narrow the
    /// jitter, never push a delay outside its band.
    pub fn new(rng: impl FnMut() -> f64 + Send + 'static) -> Backoff {
        Backoff {
            attempt: 0,
            rng: Box::new(rng),
        }
    }

    /// Returns the delay before the next attempt and advances the sequence.
    pub fn next_delay(&mut self) -> Duration {
        let base = MAXIMUM_MILLIS.min(INITIAL_MILLIS << self.attempt.min(MAX_SHIFT));
        self.attempt = self.attempt.saturating_add(1);

        let spread = (base as f64 * JITTER) as u64;
        let jittered = if spread == 0 {
            base
        } else {
            let choices = 2 * spread + 1;
            let offset = ((unit((self.rng)()) * choices as f64) as u64).min(2 * spread);
            base - spread + offset
        };
        Duration::from_millis(jittered.max(1))
    }

    /// Returns to the initial delay, after a connection that succeeded.
    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    /// How many delays have been handed out since the last reset.
    pub fn attempts(&self) -> u64 {
        self.attempt
    }
}

impl Default for Backoff {
    /// The real sequence, jittered from the operating system's random source.
    fn default() -> Backoff {
        Backoff::new(system_unit)
    }
}

impl fmt::Debug for Backoff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Backoff")
            .field("attempt", &self.attempt)
            .finish_non_exhaustive()
    }
}

/// Clamps a draw into `[0, 1]`. A value that is not a number lands in the middle of the band.
fn unit(value: f64) -> f64 {
    if value.is_nan() {
        0.5
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// A uniform value in `[0, 1)` from the operating system.
///
/// When the source fails the draw is the middle of the band: the delay loses its jitter for one
/// attempt, which is far better than a reconnect loop that cannot proceed.
fn system_unit() -> f64 {
    match SysRng.try_next_u64() {
        Ok(bits) => (bits >> 11) as f64 / (1u64 << 53) as f64,
        Err(_) => 0.5,
    }
}
