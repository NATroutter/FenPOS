//! A printer port that records what it was asked to write. Ports FakePrinterPort.
//!
//! Lets queue behaviour (ordering, capacity, pausing, failure handling) be asserted exactly, on
//! any machine, with no serial hardware attached. Writes can also be held at the door, so a test
//! can keep a job in flight for exactly as long as it needs without sleeping.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use fenpos_agent::enums::ConnectionStatus;
use fenpos_agent::serial::port::{PrinterPort, PrinterWriteError};

struct State {
    status: ConnectionStatus,
    fail_writes: bool,
    /// Writes still expected before `await_writes` returns true.
    expected: usize,
    writes: Vec<Vec<u8>>,
    /// The name of the thread each write arrived on, in arrival order.
    threads: Vec<Option<String>>,
    /// While set, a write blocks after it is counted as entered.
    held: bool,
    entered: usize,
    returned: usize,
}

pub struct FakePrinterPort {
    name: String,
    state: Mutex<State>,
    changed: Condvar,
}

impl FakePrinterPort {
    /// A port named "fake" that expects `expected_writes` writes.
    pub fn new(expected_writes: usize) -> Arc<FakePrinterPort> {
        FakePrinterPort::named("fake", expected_writes)
    }

    pub fn named(name: &str, expected_writes: usize) -> Arc<FakePrinterPort> {
        Arc::new(FakePrinterPort {
            name: name.to_string(),
            state: Mutex::new(State {
                status: ConnectionStatus::Connected,
                fail_writes: false,
                expected: expected_writes,
                writes: Vec::new(),
                threads: Vec::new(),
                held: false,
                entered: 0,
                returned: 0,
            }),
            changed: Condvar::new(),
        })
    }

    /// Blocks until the expected number of writes has happened, or the timeout elapses.
    pub fn await_writes(&self, timeout: Duration) -> bool {
        self.wait_until(timeout, |s| s.expected == 0)
    }

    /// Blocks until `count` writes have started, held or not.
    pub fn await_writes_entered(&self, count: usize, timeout: Duration) -> bool {
        self.wait_until(timeout, |s| s.entered >= count)
    }

    /// Blocks until `count` writes have returned to the caller.
    pub fn await_writes_returned(&self, count: usize, timeout: Duration) -> bool {
        self.wait_until(timeout, |s| s.returned >= count)
    }

    /// Everything written, in order.
    pub fn writes(&self) -> Vec<Vec<u8>> {
        self.lock().writes.clone()
    }

    pub fn write_count(&self) -> usize {
        self.lock().writes.len()
    }

    /// The thread each write arrived on.
    pub fn writer_threads(&self) -> Vec<Option<String>> {
        self.lock().threads.clone()
    }

    /// Makes every subsequent write fail, simulating an unresponsive printer.
    pub fn fail_writes(&self) {
        self.lock().fail_writes = true;
    }

    pub fn set_status(&self, status: ConnectionStatus) {
        self.lock().status = status;
    }

    /// Makes writes block once they start, until `release_writes`.
    pub fn hold_writes(&self) {
        self.lock().held = true;
    }

    pub fn release_writes(&self) {
        self.lock().held = false;
        self.changed.notify_all();
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait_until(&self, timeout: Duration, done: impl Fn(&State) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        while !done(&state) {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = self
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }
}

impl PrinterPort for FakePrinterPort {
    fn device_name(&self) -> &str {
        &self.name
    }

    fn status(&self) -> ConnectionStatus {
        self.lock().status
    }

    fn write(&self, payload: &[u8]) -> Result<(), PrinterWriteError> {
        let mut state = self.lock();
        state.entered += 1;
        state
            .threads
            .push(thread::current().name().map(str::to_string));
        self.changed.notify_all();
        while state.held {
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        let result = if state.fail_writes {
            Err(PrinterWriteError::new("fake failure"))
        } else {
            state.writes.push(payload.to_vec());
            Ok(())
        };
        state.expected = state.expected.saturating_sub(1);
        state.returned += 1;
        self.changed.notify_all();
        result
    }
}
