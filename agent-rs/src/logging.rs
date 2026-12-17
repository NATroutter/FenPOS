//! Process-wide logging to a daily file and to the console.
//!
//! Lines are written for an operator: local time, level and message. Nothing here adds
//! secrets and callers must not pass raw frames or credentials.

use crate::enums::LogLevel;
use chrono::{Local, NaiveDate};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::thread;
use std::time::Duration;

/// Receives log lines that should also reach the server: level, optional device, message.
pub type Reporter = Arc<dyn Fn(LogLevel, Option<&str>, &str) + Send + Sync>;

/// How many days of log files are kept.
pub const RETENTION_DAYS: u32 = 35;

const FLUSH_INTERVAL: Duration = Duration::from_secs(2);

struct State {
    dir: PathBuf,
    date: NaiveDate,
    writer: BufWriter<File>,
    debug: bool,
}

type Sink = Arc<dyn Fn(&str) + Send + Sync>;

static STATE: Mutex<Option<State>> = Mutex::new(None);
static SINK: Mutex<Option<Sink>> = Mutex::new(None);
static FLUSHER: Once = Once::new();

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn file_name(date: NaiveDate) -> String {
    date.format("Log_%-d-%-m-%Y.log").to_string()
}

fn date_of_file_name(name: &str) -> Option<NaiveDate> {
    let stem = name.strip_prefix("Log_")?.strip_suffix(".log")?;
    let mut parts = stem.split('-');
    let day = parts.next()?.parse::<u32>().ok()?;
    let month = parts.next()?.parse::<u32>().ok()?;
    let year = parts.next()?.parse::<i32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, day)
}

fn open(dir: &Path, date: NaiveDate) -> io::Result<BufWriter<File>> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(file_name(date)))?;
    Ok(BufWriter::new(file))
}

/// Deletes log files whose name date is more than `keep_days` before `today`.
///
/// Only files named `Log_<d-M-yyyy>.log` are considered, so anything else in the directory
/// is left alone.
pub fn prune(logs_dir: &Path, today: NaiveDate, keep_days: u32) -> io::Result<()> {
    let Some(cutoff) = today.checked_sub_days(chrono::Days::new(u64::from(keep_days))) else {
        return Ok(());
    };
    for entry in fs::read_dir(logs_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(date) = name.to_str().and_then(date_of_file_name) else {
            continue;
        };
        if date < cutoff {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// Opens today's log file in `logs_dir`, prunes old files and starts the flush thread.
///
/// With `debug` false, [`debug`] lines are dropped. Calling it again replaces the previous
/// target.
pub fn init(logs_dir: &Path, debug: bool) -> io::Result<()> {
    fs::create_dir_all(logs_dir)?;
    let today = Local::now().date_naive();
    prune(logs_dir, today, RETENTION_DAYS)?;
    let writer = open(logs_dir, today)?;
    {
        let mut state = lock(&STATE);
        if let Some(old) = state.as_mut() {
            let _ = old.writer.flush();
        }
        *state = Some(State {
            dir: logs_dir.to_path_buf(),
            date: today,
            writer,
            debug,
        });
    }
    FLUSHER.call_once(|| {
        let _ = thread::Builder::new().name("log-flush".into()).spawn(|| {
            loop {
                thread::sleep(FLUSH_INTERVAL);
                flush();
            }
        });
    });
    Ok(())
}

/// Sends every console line to `sink` instead of stderr.
pub fn set_console_sink(sink: Box<dyn Fn(&str) + Send + Sync>) {
    *lock(&SINK) = Some(Arc::from(sink));
}

/// Sends console lines to stderr again, undoing [`set_console_sink`].
pub fn clear_console_sink() {
    *lock(&SINK) = None;
}

/// Writes buffered file output to disk.
pub fn flush() {
    if let Some(state) = lock(&STATE).as_mut() {
        let _ = state.writer.flush();
    }
}

fn write(level: LogLevel, message: &str) {
    let now = Local::now();
    let line = format!("{} [{}] {}", now.format("%H:%M:%S"), level.wire(), message);
    {
        let mut guard = lock(&STATE);
        if let Some(state) = guard.as_mut() {
            if level == LogLevel::Debug && !state.debug {
                return;
            }
            roll(state, now.date_naive());
            let _ = writeln!(state.writer, "{line}");
        } else if level == LogLevel::Debug {
            return;
        }
    }
    let sink = lock(&SINK).clone();
    match sink {
        Some(sink) => sink(&line),
        None => eprintln!("{line}"),
    }
}

/// Starts a new file when the local date has moved on, keeping the old one on failure.
fn roll(state: &mut State, today: NaiveDate) {
    if state.date == today {
        return;
    }
    let _ = state.writer.flush();
    if let Ok(writer) = open(&state.dir, today) {
        state.writer = writer;
        state.date = today;
        let _ = prune(&state.dir, today, RETENTION_DAYS);
    }
}

pub fn info(message: &str) {
    write(LogLevel::Info, message);
}

pub fn warn(message: &str) {
    write(LogLevel::Warn, message);
}

pub fn error(message: &str) {
    write(LogLevel::Error, message);
}

/// Printed only when [`init`] was called with `debug` true.
pub fn debug(message: &str) {
    write(LogLevel::Debug, message);
}
