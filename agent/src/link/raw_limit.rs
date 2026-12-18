//! How often one device will take a raw write.
//!
//! A token bucket per device: ten in hand, five a second back. An operator on the Tools tab never
//! approaches that, and a server driving a print head continuously does immediately.
//!
//! This does not make the hardware safe from a compromised server, which can still burn paper by
//! dispatching jobs. It covers the one path with nothing else in it: a raw write goes straight to
//! the port, with no queue, no depth cap and no ordering against anything else, so it is the only
//! place a server reaches a print head with none of this agent's machinery in between.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};

use crate::print::job::Clock;

/// Writes allowed in one burst, which is also the bucket's size.
const BURST: f64 = 10.0;

/// Writes given back per second.
const PER_SECOND: f64 = 5.0;

struct Bucket {
    tokens: f64,
    refilled: DateTime<Utc>,
}

/// A raw write allowance per device, shared by every thread that handles a raw write.
pub struct RawWriteLimit {
    clock: Clock,
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl RawWriteLimit {
    pub fn new(clock: Clock) -> RawWriteLimit {
        RawWriteLimit {
            clock,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Takes one write's worth of allowance for `device`, and says whether the write may proceed.
    pub fn try_acquire(&self, device: &str) -> bool {
        let now = (self.clock)();
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        let bucket = buckets.entry(device.to_string()).or_insert(Bucket {
            tokens: BURST,
            refilled: now,
        });

        // A clock set back counts as no time passing, rather than as time taken back out of the
        // bucket until the clock catches up.
        let elapsed = (now - bucket.refilled).num_milliseconds().max(0) as f64 / 1000.0;
        bucket.tokens = BURST.min(bucket.tokens + elapsed * PER_SECOND);
        bucket.refilled = now;
        if bucket.tokens < 1.0 {
            return false;
        }
        bucket.tokens -= 1.0;
        true
    }

    /// Removes the bucket for a device the agent no longer has.
    pub fn forget(&self, device: &str) {
        self.buckets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(device);
    }
}

impl fmt::Debug for RawWriteLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawWriteLimit").finish_non_exhaustive()
    }
}
