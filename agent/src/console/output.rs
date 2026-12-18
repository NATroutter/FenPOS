//! Where console commands write what they print.
//!
//! A value handed to each command rather than a global, so the sink is an ordinary dependency and
//! a test can capture exactly what a command printed.

use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

type Sink = Arc<dyn Fn(&str) + Send + Sync>;

/// The lines a captured output has received, in order.
pub type Captured = Arc<Mutex<Vec<String>>>;

#[derive(Clone)]
pub struct ConsoleOutput {
    sink: Sink,
}

impl ConsoleOutput {
    /// Writes each line to standard output.
    ///
    /// Commands run on the console's own thread between prompts, so nothing is being edited while
    /// they print. A closed or broken stdout loses the line rather than ending the process.
    pub fn stdout() -> ConsoleOutput {
        ConsoleOutput::new(|line| {
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "{line}");
            let _ = stdout.flush();
        })
    }

    /// Sends each line to `sink`.
    pub fn new(sink: impl Fn(&str) + Send + Sync + 'static) -> ConsoleOutput {
        ConsoleOutput {
            sink: Arc::new(sink),
        }
    }

    /// Keeps every line, for reading back afterwards.
    pub fn capture() -> (ConsoleOutput, Captured) {
        let lines: Captured = Arc::new(Mutex::new(Vec::new()));
        let kept = lines.clone();
        let out = ConsoleOutput::new(move |line| {
            kept.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line.to_string());
        });
        (out, lines)
    }

    /// Writes one line.
    pub fn println(&self, line: &str) {
        (self.sink)(line);
    }
}
