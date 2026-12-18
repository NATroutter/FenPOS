//! Notices an idle printer being unplugged.
//!
//! A port that is only open and idle gives the agent no signal when its device goes away, because
//! nothing is written to it. The first sign would be the next job failing. One thread for the whole
//! agent asks each connected handler whether its port still exists, so an unplug is seen and the
//! reconnect started before that job arrives.

use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::logging;
use crate::serial::handler::{Presence, SerialHandler};

/// How often every connected port is checked.
pub const PRESENCE_INTERVAL: Duration = Duration::from_secs(2);

/// The handlers the checker walks. The manager owns the list and the checker only reads it.
pub type SharedHandlers = Arc<Mutex<Vec<(String, Arc<SerialHandler>)>>>;

/// Called after a tick that found a port gone, so the change is reported at once.
pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// Where the manager keeps its [`OnChange`]. Set after the checker starts, because what it
/// reports to is built later than the manager.
pub type SharedOnChange = Arc<Mutex<Option<OnChange>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Stop {
    stopped: Mutex<bool>,
    wake: Condvar,
}

impl Stop {
    /// Waits for `interval`, returning `true` as soon as stop is signalled.
    fn wait(&self, interval: Duration) -> bool {
        let deadline = Instant::now() + interval;
        let mut stopped = lock(&self.stopped);
        while !*stopped {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            stopped = self
                .wake
                .wait_timeout(stopped, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        true
    }
}

/// The shared idle check thread.
pub struct PresenceChecker {
    stop: Arc<Stop>,
    thread: Option<JoinHandle<()>>,
}

impl PresenceChecker {
    /// Starts the thread. Each tick copies the handler list and releases its lock before checking
    /// anything, so a slow check never holds up a config sync. A tick in which any port was lost
    /// ends with one call to the hook in `on_change`, if one is set by then.
    ///
    /// A tick that panics is logged and the next tick runs as usual, so one bad check cannot end
    /// unplug detection for every printer.
    pub fn start(
        handlers: SharedHandlers,
        on_change: SharedOnChange,
        interval: Duration,
    ) -> PresenceChecker {
        let stop = Arc::new(Stop {
            stopped: Mutex::new(false),
            wake: Condvar::new(),
        });
        let signal = Arc::clone(&stop);
        let spawned = thread::Builder::new()
            .name("fenpos-agent-presence".to_string())
            .spawn(move || {
                while !signal.wait(interval) {
                    let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
                        tick(&handlers, &on_change);
                    }));
                    if outcome.is_err() {
                        logging::error("The port presence check failed and will run again");
                    }
                }
            });
        let thread = match spawned {
            Ok(thread) => Some(thread),
            Err(e) => {
                logging::error(&format!("Could not start the port presence check: {e}"));
                None
            }
        };
        PresenceChecker { stop, thread }
    }

    /// Signals the thread and waits for it. Does nothing the second time.
    pub fn stop(&mut self) {
        *lock(&self.stop.stopped) = true;
        self.stop.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Checks every handler once, then calls the hook if any port was lost.
fn tick(handlers: &SharedHandlers, on_change: &SharedOnChange) {
    let snapshot: Vec<Arc<SerialHandler>> = lock(handlers)
        .iter()
        .map(|(_, handler)| Arc::clone(handler))
        .collect();
    let mut lost = false;
    for handler in snapshot {
        lost |= handler.check_presence() == Presence::Lost;
    }
    if !lost {
        return;
    }
    // Cloned out first, so the hook runs without the lock held.
    let hook = lock(on_change).clone();
    if let Some(hook) = hook {
        hook();
    }
}

impl Drop for PresenceChecker {
    fn drop(&mut self) {
        self.stop();
    }
}
