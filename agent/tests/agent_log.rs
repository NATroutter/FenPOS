//! The agent log: every line is logged locally and forwarded to the server best effort.

use std::sync::{Arc, Mutex};

use chrono::DateTime;
use fenpos_agent::enums::LogLevel;
use fenpos_agent::link::FrameSender;
use fenpos_agent::link::agent_log::{AgentLog, MAX_MESSAGE_UNITS};
use fenpos_agent::link::frames::{AgentFrame, LogLine};

/// Records every frame and answers as a link that is up or down.
struct Recorder {
    connected: bool,
    sent: Mutex<Vec<AgentFrame>>,
}

impl Recorder {
    fn new(connected: bool) -> Arc<Recorder> {
        Arc::new(Recorder {
            connected,
            sent: Mutex::new(Vec::new()),
        })
    }

    fn lines(&self) -> Vec<LogLine> {
        self.sent
            .lock()
            .expect("sent")
            .iter()
            .map(|frame| match frame {
                AgentFrame::Log(line) => line.clone(),
                other => panic!("sent a {} frame", other.type_name()),
            })
            .collect()
    }
}

impl FrameSender for Recorder {
    fn send(&self, frame: AgentFrame) -> bool {
        self.sent.lock().expect("sent").push(frame);
        self.connected
    }
}

fn log_over(recorder: &Arc<Recorder>) -> AgentLog {
    AgentLog::new(Arc::clone(recorder) as Arc<dyn FrameSender>)
}

#[test]
fn forwards_each_level_with_its_device() {
    let recorder = Recorder::new(true);
    let log = log_over(&recorder);

    log.info(Some("kitchen"), "Port opened");
    log.warn(None, "Queue is filling");
    log.error(Some("bar"), "Port refused to open");

    let lines = recorder.lines();
    let summary: Vec<(LogLevel, Option<&str>, &str)> = lines
        .iter()
        .map(|line| (line.level, line.device.as_deref(), line.message.as_str()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (LogLevel::Info, Some("kitchen"), "Port opened"),
            (LogLevel::Warn, None, "Queue is filling"),
            (LogLevel::Error, Some("bar"), "Port refused to open"),
        ]
    );
}

#[test]
fn stamps_each_line_with_a_utc_instant_to_the_millisecond() {
    let recorder = Recorder::new(true);
    log_over(&recorder).info(None, "hello");

    let at = recorder.lines()[0].at.clone();
    assert!(DateTime::parse_from_rfc3339(&at).is_ok(), "{at}");
    assert!(at.ends_with('Z'), "{at}");
    let fraction = at
        .split('.')
        .nth(1)
        .unwrap_or_else(|| panic!("{at} has no fraction"));
    assert_eq!(fraction.len(), "123Z".len(), "{at}");
}

#[test]
fn a_link_that_is_down_costs_the_caller_nothing() {
    let recorder = Recorder::new(false);
    let log = log_over(&recorder);

    log.error(Some("kitchen"), "Port refused to open");

    assert_eq!(recorder.lines().len(), 1);
}

#[test]
fn leaves_a_message_within_the_limit_alone() {
    let recorder = Recorder::new(true);
    let message = "x".repeat(MAX_MESSAGE_UNITS);

    log_over(&recorder).info(None, &message);

    assert_eq!(recorder.lines()[0].message, message);
}

#[test]
fn truncates_a_long_message_to_the_limit_in_utf16_units() {
    let recorder = Recorder::new(true);
    // Each of these is one UTF-16 unit and two UTF-8 bytes, so counting bytes would cut at 500.
    let message = "ä".repeat(MAX_MESSAGE_UNITS + 200);

    log_over(&recorder).info(None, &message);

    assert_eq!(recorder.lines()[0].message, "ä".repeat(MAX_MESSAGE_UNITS));
}

#[test]
fn does_not_split_a_surrogate_pair_at_the_limit() {
    let recorder = Recorder::new(true);
    // 999 units then an emoji of two: the pair straddles the limit and is dropped whole.
    let message = format!("{}😀tail", "x".repeat(MAX_MESSAGE_UNITS - 1));

    log_over(&recorder).warn(None, &message);

    assert_eq!(
        recorder.lines()[0].message,
        "x".repeat(MAX_MESSAGE_UNITS - 1)
    );
}

#[test]
fn the_reporter_routes_each_level() {
    let recorder = Recorder::new(true);
    let reporter = log_over(&recorder).reporter();

    reporter(LogLevel::Info, Some("kitchen"), "one");
    reporter(LogLevel::Warn, None, "two");
    reporter(LogLevel::Error, Some("bar"), "three");

    let levels: Vec<(LogLevel, Option<String>, String)> = recorder
        .lines()
        .into_iter()
        .map(|line| (line.level, line.device, line.message))
        .collect();
    assert_eq!(
        levels,
        vec![
            (
                LogLevel::Info,
                Some("kitchen".to_string()),
                "one".to_string()
            ),
            (LogLevel::Warn, None, "two".to_string()),
            (
                LogLevel::Error,
                Some("bar".to_string()),
                "three".to_string()
            ),
        ]
    );
}

/// The server refuses a log frame with an empty message, so one is never sent.
#[test]
fn an_empty_message_is_not_forwarded() {
    let recorder = Recorder::new(true);
    let log = log_over(&recorder);

    log.info(Some("kitchen"), "");
    log.warn(None, "");
    log.error(None, "");
    log_over(&recorder).reporter()(LogLevel::Warn, Some("kitchen"), "");

    assert!(recorder.lines().is_empty());
}

#[test]
fn the_reporter_keeps_debug_lines_local() {
    let recorder = Recorder::new(true);
    let reporter = log_over(&recorder).reporter();

    reporter(LogLevel::Debug, Some("kitchen"), "noise");

    assert!(recorder.lines().is_empty());
}
