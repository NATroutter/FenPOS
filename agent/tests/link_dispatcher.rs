//! What the agent does with what the server sends.
//!
//! The premise being tested is distrust: a dispatch is checked against this agent's own device
//! set, a job it cannot render is refused, a repeated identifier prints nothing, and every refusal
//! is reported. A dropped job that is never reported leaves the panel showing QUEUED forever,
//! which looks like a slow printer rather than one that will never print.
//!
//! The stack is the agent's own over fake serial ports: a queued job and a raw write both reach
//! the fake port through the connection manager, as they do in the agent.

mod support;

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use fenpos_agent::enums::{Align, Connection, Font, JobState, Linefeed, LogLevel};
use fenpos_agent::link::FrameSender;
use fenpos_agent::link::codec::MAX_REPORTED_OUTSTANDING;
use fenpos_agent::link::dispatcher::{LinkDispatcher, describe_port, dropped_devices_message};
use fenpos_agent::link::frames::{
    AgentFrame, AssetRaster, CommandResult, ConfigSync, DeviceCommandKind, JobUpdate, LogLine,
    PROTOCOL_VERSION, PortsResult, ServerFrame, StatusReport, Welcome, WireDirective, WireJob,
    WireLine, WireSpan,
};
use fenpos_agent::markup::images::NoImages;
use support::dispatcher_stack::{RecordingSender, Stack, device, device_with_depth, sync};
use support::fake_ports::WriteMode;
use tokio::sync::mpsc;

/// How long a test waits for something the dispatcher or a queue should produce quickly.
const PATIENCE: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------

struct Fixture {
    stack: Stack,
    sent: Arc<RecordingSender>,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture::over(Stack::new())
    }

    fn over(stack: Stack) -> Fixture {
        let sent = Arc::new(RecordingSender::default());
        stack.dispatcher.attach(sent.clone());
        Fixture { stack, sent }
    }

    fn dispatcher(&self) -> &Arc<LinkDispatcher> {
        &self.stack.dispatcher
    }

    async fn handle(&self, frame: ServerFrame) {
        self.dispatcher().handle(frame).await;
    }

    /// Pushes a device as configuration and starts the queues.
    async fn configure(&self, name: &str) {
        self.handle(ServerFrame::ConfigSync(sync(vec![device(name)])))
            .await;
        self.stack.printing.start();
    }

    fn frames(&self) -> Vec<AgentFrame> {
        self.sent.frames()
    }

    fn written(&self) -> Vec<u8> {
        self.stack.ports.written()
    }

    fn updates(&self) -> Vec<JobUpdate> {
        self.frames()
            .into_iter()
            .filter_map(|frame| match frame {
                AgentFrame::JobUpdate(update) => Some(update),
                _ => None,
            })
            .collect()
    }

    fn last_result(&self) -> CommandResult {
        last_of(&self.frames(), as_result).expect("no command.result was sent")
    }

    fn last_log(&self) -> LogLine {
        last_of(&self.frames(), as_log).expect("no log line was sent")
    }

    /// Waits for the most recent frame of a kind.
    async fn await_frame<T>(&self, pick: fn(&AgentFrame) -> Option<T>) -> T {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if let Some(found) = last_of(&self.frames(), pick) {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the frame never arrived; saw {:#?}", self.frames());
    }

    /// Waits for an update reporting `job_id` in `state`.
    async fn await_update(&self, job_id: &str, state: JobState) -> JobUpdate {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if let Some(update) = self
                .updates()
                .into_iter()
                .find(|update| update.job_id == job_id && update.status == state)
            {
                return update;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no {state:?} update for {job_id}; saw {:#?}", self.frames());
    }

    /// Waits until the fake port has taken bytes containing `text`.
    async fn await_written(&self, text: &str) {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if occurrences(&self.written(), text) > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "nothing containing '{text}' was written; saw {:?}",
            String::from_utf8_lossy(&self.written())
        );
    }
}

fn last_of<T>(frames: &[AgentFrame], pick: fn(&AgentFrame) -> Option<T>) -> Option<T> {
    frames.iter().rev().find_map(pick)
}

fn as_result(frame: &AgentFrame) -> Option<CommandResult> {
    match frame {
        AgentFrame::CommandResult(result) => Some(result.clone()),
        _ => None,
    }
}

fn as_log(frame: &AgentFrame) -> Option<LogLine> {
    match frame {
        AgentFrame::Log(line) => Some(line.clone()),
        _ => None,
    }
}

fn as_status(frame: &AgentFrame) -> Option<StatusReport> {
    match frame {
        AgentFrame::StatusReport(report) => Some(report.clone()),
        _ => None,
    }
}

fn as_ports(frame: &AgentFrame) -> Option<PortsResult> {
    match frame {
        AgentFrame::PortsResult(result) => Some(result.clone()),
        _ => None,
    }
}

fn occurrences(haystack: &[u8], needle: &str) -> usize {
    haystack
        .windows(needle.len())
        .filter(|window| *window == needle.as_bytes())
        .count()
}

fn span(text: &str, width_mult: u8) -> WireSpan {
    WireSpan {
        text: text.to_string(),
        bold: false,
        underline: 0,
        invert: false,
        width_mult,
        height_mult: 1,
        font: Font::A,
    }
}

fn job(job_id: &str, device: &str, lines: Vec<WireLine>) -> ServerFrame {
    ServerFrame::JobDispatch(WireJob {
        job_id: job_id.to_string(),
        device: device.to_string(),
        linefeed: Linefeed::Lf,
        lines,
    })
}

fn dispatch(job_id: &str, device: &str, text: &str) -> ServerFrame {
    job(
        job_id,
        device,
        vec![WireLine {
            align: Align::Left,
            spans: vec![span(text, 1)],
            directives: Vec::new(),
        }],
    )
}

fn command(kind: DeviceCommandKind, request_id: &str, device: &str) -> ServerFrame {
    command_for_job(kind, request_id, device, None)
}

fn command_for_job(
    kind: DeviceCommandKind,
    request_id: &str,
    device: &str,
    job_id: Option<&str>,
) -> ServerFrame {
    ServerFrame::DeviceCommand {
        kind,
        request_id: request_id.to_string(),
        device: device.to_string(),
        job_id: job_id.map(str::to_string),
    }
}

fn raw(request_id: &str, device: &str, bytes: &str) -> ServerFrame {
    ServerFrame::RawWrite {
        request_id: request_id.to_string(),
        device: device.to_string(),
        bytes: bytes.to_string(),
    }
}

fn welcome(protocol_version: i32) -> ServerFrame {
    ServerFrame::Welcome(Welcome {
        protocol_version,
        agent_id: "agent-1".to_string(),
        agent_name: "Kitchen".to_string(),
        server_time: "2026-09-04T10:00:00Z".to_string(),
    })
}

async fn exhaust_raw_budget(fixture: &Fixture) {
    for write in 1..=10 {
        fixture
            .handle(raw(&format!("req-{write}"), "kitchen", "QUJD"))
            .await;
    }
    fixture.handle(raw("req-11", "kitchen", "QUJD")).await;
    assert!(
        !fixture.last_result().ok,
        "the eleventh write should have exhausted kitchen's burst"
    );
}

// ---------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopts_a_device_set_the_server_pushes() {
    let fixture = Fixture::new();

    fixture
        .handle(ServerFrame::ConfigSync(sync(vec![device("kitchen")])))
        .await;

    let applied = fixture.stack.applied.lock().unwrap().clone();
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0][0].name, "kitchen");
    assert_eq!(fixture.stack.registry.size(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopts_an_empty_device_set() {
    let fixture = Fixture::new();
    fixture
        .handle(ServerFrame::ConfigSync(sync(vec![device("kitchen")])))
        .await;

    fixture.handle(ServerFrame::ConfigSync(sync(vec![]))).await;

    assert_eq!(fixture.stack.registry.size(), 0);
}

/// The images are part of the same snapshot, so adopting one adopts both. Without this a job
/// naming a logo would fail on an agent the server had just finished configuring.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopts_the_images_that_arrive_with_the_device_set() {
    let fixture = Fixture::new();

    fixture
        .handle(ServerFrame::ConfigSync(ConfigSync {
            assets: vec![AssetRaster {
                name: "logo".to_string(),
                width_dots: 16,
                height_dots: 2,
                data: Arc::from(vec![0u8; 4]),
            }],
            ..sync(vec![device("kitchen")])
        }))
        .await;

    assert_eq!(
        fixture
            .stack
            .registry
            .raster("logo", 16)
            .unwrap()
            .height_dots,
        2
    );
}

/// Nothing registered a refusal handler, so this exercises the default: reaching it does not
/// panic and applies nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn survives_a_welcome_from_a_server_on_a_different_protocol() {
    let fixture = Fixture::new();

    fixture.handle(welcome(99)).await;

    assert!(fixture.updates().is_empty());
}

/// Not merely logged. A version this agent does not speak means the next dispatch may carry a
/// directive it cannot render, so it stops rather than failing receipt by receipt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stops_the_link_when_the_server_speaks_a_different_protocol() {
    let fixture = Fixture::new();
    let refused = Arc::new(AtomicBool::new(false));
    let flag = refused.clone();
    fixture
        .dispatcher()
        .on_welcome_refused(Box::new(move || flag.store(true, Ordering::SeqCst)));

    fixture.handle(welcome(PROTOCOL_VERSION as i32 + 1)).await;

    assert!(refused.load(Ordering::SeqCst));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn does_not_stop_the_link_for_a_matching_protocol() {
    let fixture = Fixture::new();
    let refused = Arc::new(AtomicBool::new(false));
    let flag = refused.clone();
    fixture
        .dispatcher()
        .on_welcome_refused(Box::new(move || flag.store(true, Ordering::SeqCst)));

    fixture.handle(welcome(PROTOCOL_VERSION as i32)).await;

    assert!(!refused.load(Ordering::SeqCst));
}

// ---------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prints_a_dispatched_job() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture
        .handle(dispatch("job-1", "kitchen", "Kahvi 2.50"))
        .await;

    fixture.await_written("Kahvi 2.50").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_a_job_it_printed() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture.handle(dispatch("job-1", "kitchen", "Kahvi")).await;
    fixture.await_written("Kahvi").await;

    let completed = fixture.await_update("job-1", JobState::Completed).await;
    assert_eq!(completed.lines, Some(1));
    assert!(completed.bytes.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_that_it_started_printing() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture.handle(dispatch("job-1", "kitchen", "Kahvi")).await;
    fixture.await_written("Kahvi").await;

    fixture.await_update("job-1", JobState::Printing).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_a_job_for_a_device_it_does_not_have() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture.handle(dispatch("job-1", "bar", "Kahvi")).await;

    let failed = fixture.await_update("job-1", JobState::Failed).await;
    assert_eq!(failed.error_code.as_deref(), Some("unknown_device"));
    assert_eq!(
        failed.error_message.as_deref(),
        Some("This agent has no device named 'bar'")
    );
}

/// The ported test sends a feed of 999. The wire holds a feed in a byte, so the value out of a
/// printer's range that can still be represented here is zero. The codec would have refused it,
/// but a job reaching the dispatcher some other way must still fail cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_a_job_it_cannot_render() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture
        .handle(job(
            "job-1",
            "kitchen",
            vec![WireLine {
                align: Align::Left,
                spans: Vec::new(),
                directives: vec![WireDirective::Feed(0)],
            }],
        ))
        .await;

    let failed = fixture.await_update("job-1", JobState::Failed).await;
    assert_eq!(failed.error_code.as_deref(), Some("invalid_job"));
    assert!(fixture.written().is_empty());
}

/// A span past what the render model accepts. The renderer refuses it by name, so the job is
/// failed as unrenderable with that reason. A renderer that panics instead is covered beside the
/// dispatcher, which reports it with a generic reason rather than the panic's own text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_a_job_whose_render_fails_for_a_reason_nobody_enumerated() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture
        .handle(job(
            "job-1",
            "kitchen",
            vec![WireLine {
                align: Align::Left,
                spans: vec![span("Kahvi", 99)],
                directives: Vec::new(),
            }],
        ))
        .await;

    let failed = fixture.await_update("job-1", JobState::Failed).await;
    assert_eq!(failed.error_code.as_deref(), Some("invalid_job"));
    assert_eq!(
        failed.error_message.as_deref(),
        Some("widthMult must be 1..8, got 99")
    );
    assert!(fixture.written().is_empty());
}

/// Nothing on this side can tell a second copy of a dispatch from a new one except by its
/// identifier, and a receipt printed twice costs whoever is holding the paper.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prints_a_repeated_job_identifier_only_once() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture.handle(dispatch("job-1", "kitchen", "Kahvi")).await;
    fixture.await_written("Kahvi").await;
    fixture.handle(dispatch("job-1", "kitchen", "Kahvi")).await;

    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(occurrences(&fixture.written(), "Kahvi"), 1);
}

/// A repeat of a job that already finished is not counted as outstanding again: the server
/// already holds its final state, and naming it in the next hello would claim it is still here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn does_not_hold_a_finished_job_as_outstanding_after_a_repeat() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.handle(dispatch("job-1", "kitchen", "Kahvi")).await;
    fixture.await_update("job-1", JobState::Completed).await;

    fixture.handle(dispatch("job-1", "kitchen", "Kahvi")).await;

    assert_eq!(fixture.dispatcher().outstanding_job_ids(), Some(Vec::new()));
}

/// A console job carries an identifier the server never issued. Reporting it would make the
/// server log a warning for a job it has no record of.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn does_not_report_jobs_the_server_never_issued() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    let kitchen = fixture.stack.registry.device("kitchen").unwrap();

    fixture
        .stack
        .printing
        .submit(&kitchen, r#"{"data":"local"}"#, &NoImages)
        .unwrap();
    fixture.await_written("local").await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    assert!(
        fixture.updates().is_empty(),
        "expected no job updates, got {:#?}",
        fixture.frames()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_a_job_the_queue_refused() {
    let fixture = Fixture::new();
    fixture
        .stack
        .ports
        .set_write_mode(WriteMode::Fail(io::ErrorKind::BrokenPipe));
    fixture.configure("kitchen").await;

    fixture.handle(dispatch("job-1", "kitchen", "Kahvi")).await;

    let failed = fixture.await_update("job-1", JobState::Failed).await;
    assert_eq!(failed.error_code.as_deref(), Some("print_failed"));
    assert!(!failed.error_message.unwrap_or_default().trim().is_empty());
}

/// A device the registry holds but that has no queue cannot take the job. The reply names the
/// device as unusable rather than quoting the print service.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_a_job_for_a_device_with_no_queue() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    // The registry alone changes, so the device is known but the queues never heard of it.
    fixture.stack.registry.apply(vec![device("bar")]);

    fixture.handle(dispatch("job-1", "bar", "Kahvi")).await;

    let failed = fixture.await_update("job-1", JobState::Failed).await;
    assert_eq!(failed.error_code.as_deref(), Some("unknown_device"));
    assert_eq!(
        failed.error_message.as_deref(),
        Some("Device 'bar' is not usable on this agent")
    );
    assert_eq!(fixture.dispatcher().outstanding_job_ids(), Some(Vec::new()));
}

// ---------------------------------------------------------------------
// Cancel
// ---------------------------------------------------------------------

/// The server sends a cancel without knowing whether the paper has moved. A job still waiting is
/// withdrawn, and the cancellation is reported like any other state change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancels_a_job_that_has_not_started() {
    let fixture = Fixture::new();
    // Not started, so the job stays queued.
    fixture
        .handle(ServerFrame::ConfigSync(sync(vec![device("kitchen")])))
        .await;
    fixture.handle(dispatch("job-1", "kitchen", "Kahvi")).await;

    fixture
        .handle(ServerFrame::JobCancel {
            job_id: "job-1".to_string(),
        })
        .await;

    fixture.await_update("job-1", JobState::Cancelled).await;
    assert_eq!(fixture.dispatcher().outstanding_job_ids(), Some(Vec::new()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ignores_a_cancel_for_a_job_it_does_not_have() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.sent.clear();

    fixture
        .handle(ServerFrame::JobCancel {
            job_id: "nope".to_string(),
        })
        .await;

    assert!(fixture.frames().is_empty(), "{:#?}", fixture.frames());
}

// ---------------------------------------------------------------------
// Raw write
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_a_raw_write_for_a_device_this_agent_does_not_have() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture.handle(raw("req-1", "nosuchdevice", "QUJD")).await;

    let result = fixture.last_result();
    assert!(!result.ok);
    assert_eq!(
        result.message.as_deref(),
        Some("This agent has no device named 'nosuchdevice'")
    );
    assert!(fixture.written().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_a_raw_write_whose_payload_is_not_base64() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture
        .handle(raw("req-1", "kitchen", "!!!not base64!!!"))
        .await;

    let result = fixture.last_result();
    assert!(!result.ok);
    assert_eq!(
        result.message.as_deref(),
        Some("Payload was not valid base64")
    );
    assert!(fixture.written().is_empty());
}

/// Logged at warning level even on success, because this is the one thing in the system worth
/// noticing in a log nobody was reading closely.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writes_a_valid_raw_payload_to_the_port_and_says_so() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture.handle(raw("req-1", "kitchen", "QUJD")).await;

    assert_eq!(fixture.written(), b"ABC");
    let result = fixture.last_result();
    assert!(result.ok);
    assert_eq!(result.request_id, "req-1");
    assert_eq!(result.message.as_deref(), Some("Wrote 3 bytes"));
    let logged = fixture.last_log();
    assert_eq!(logged.level, LogLevel::Warn);
    assert_eq!(logged.message, "Raw write of 3 bytes");
    assert_eq!(logged.device.as_deref(), Some("kitchen"));
}

/// The decoder takes base64 with or without its padding, and the status report still follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepts_a_raw_payload_without_padding() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.sent.clear();

    fixture.handle(raw("req-1", "kitchen", "QUI")).await;

    assert_eq!(fixture.written(), b"AB");
    assert!(fixture.last_result().ok);
    assert!(last_of(&fixture.frames(), as_status).is_some());
}

/// The eleven-write burst runs on the dispatcher's real clock. Eleven writes finish far inside
/// the 200 ms it takes the limiter to give one token back at five a second.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forgets_a_raw_write_budget_when_a_device_is_removed() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    exhaust_raw_budget(&fixture).await;

    // The device drops out of one snapshot and reappears, under the same name, in the next.
    fixture.handle(ServerFrame::ConfigSync(sync(vec![]))).await;
    fixture
        .handle(ServerFrame::ConfigSync(sync(vec![device("kitchen")])))
        .await;
    fixture.handle(raw("req-12", "kitchen", "QUJD")).await;

    assert!(
        fixture.last_result().ok,
        "a device re-added under a name that was gone should start with a fresh burst"
    );
}

/// A server sending the same snapshot again must not be a way to buy a fresh burst. Only a
/// device that actually left loses its bucket.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keeps_a_raw_write_budget_for_a_device_that_survives_a_configuration_update() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    exhaust_raw_budget(&fixture).await;

    fixture
        .handle(ServerFrame::ConfigSync(sync(vec![device("kitchen")])))
        .await;
    fixture.handle(raw("req-12", "kitchen", "QUJD")).await;

    let result = fixture.last_result();
    assert!(
        !result.ok,
        "a device that was never removed must not get a fresh burst just by reappearing in a snapshot"
    );
    assert_eq!(
        result.message.as_deref(),
        Some("Too many raw writes for this device; try again in a moment")
    );
}

/// Unpairing does not go through `config.sync` at all: it calls the configuration callback with
/// an empty device set directly. The bucket must be forgotten on that path too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forgets_raw_write_budgets_when_unpairing_clears_the_device_set() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    exhaust_raw_budget(&fixture).await;

    let apply = fixture.stack.apply_config.clone();
    tokio::task::spawn_blocking(move || apply(Vec::new(), None, None))
        .await
        .unwrap();
    fixture
        .handle(ServerFrame::ConfigSync(sync(vec![device("kitchen")])))
        .await;
    fixture.handle(raw("req-12", "kitchen", "QUJD")).await;

    assert!(
        fixture.last_result().ok,
        "unpairing should have forgotten kitchen's exhausted bucket along with the device"
    );
}

// ---------------------------------------------------------------------
// Device control
// ---------------------------------------------------------------------

/// What matters is that the request is answered and correlated, with the ports the system lists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_a_scan_with_the_serial_ports_it_can_see() {
    let fixture = Fixture::new();

    fixture
        .handle(ServerFrame::PortsScan {
            request_id: "req-1".to_string(),
        })
        .await;

    let result = fixture.await_frame(as_ports).await;
    assert_eq!(result.request_id, "req-1");
    assert_eq!(result.ports.len(), 1);
    assert_eq!(result.ports[0].name, "COM3");
    assert_eq!(result.ports[0].description, "FT232R USB UART");
    assert_eq!(result.ports[0].vendor_id, 0x0403);
    assert_eq!(result.ports[0].product_id, 0x6001);
    assert_eq!(result.ports[0].serial_number, "A1");
}

/// Every one of these is a bound in the server's port schema. The server validates the whole
/// frame, so one over-long field discards the entire scan and the picker shows nothing.
#[test]
fn clamps_a_port_description_to_what_the_server_will_accept() {
    let port = describe_port(
        &format!("/dev/{}", "x".repeat(300)),
        &"d".repeat(300),
        -1,
        -1,
        &"s".repeat(200),
        Connection::Serial,
    );

    assert_eq!(port.name.encode_utf16().count(), 256);
    assert_eq!(port.description.encode_utf16().count(), 256);
    assert_eq!(port.serial_number.encode_utf16().count(), 128);
    assert_eq!(port.vendor_id, 0);
    assert_eq!(port.product_id, 0);
}

#[test]
fn leaves_an_ordinary_usb_port_alone() {
    let port = describe_port(
        "/dev/ttyUSB0",
        "USB Serial",
        0x1a86,
        0x7523,
        "ABC123",
        Connection::Serial,
    );

    assert_eq!(port.name, "/dev/ttyUSB0");
    assert_eq!(port.description, "USB Serial");
    assert_eq!(port.vendor_id, 0x1a86);
    assert_eq!(port.product_id, 0x7523);
    assert_eq!(port.serial_number, "ABC123");
}

/// A USB descriptor is chosen by whoever made the device, so a control character in one is
/// escaped before it reaches the server.
#[test]
fn escapes_what_the_device_reports_about_itself() {
    let port = describe_port(
        "COM3",
        "evil\nline {RED}",
        1,
        2,
        "s\u{7}",
        Connection::Serial,
    );

    assert_eq!(port.description, "evil\\u000Aline \\u007BRED}");
    assert_eq!(port.serial_number, "s\\u0007");
}

#[test]
fn keeps_the_connection_type_a_port_was_listed_with() {
    let port = describe_port("usb/lp0", "", 1, 2, "", Connection::UsbPrinter);

    assert_eq!(port.connection, Connection::UsbPrinter);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pauses_and_resumes_a_device() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture
        .handle(command(DeviceCommandKind::Pause, "req-1", "kitchen"))
        .await;
    assert!(fixture.stack.printing.queue("kitchen").unwrap().is_paused());
    let paused = fixture.last_result();
    assert!(paused.ok);
    assert_eq!(paused.message.as_deref(), Some("Printing paused"));

    fixture.sent.clear();
    fixture
        .handle(command(DeviceCommandKind::Resume, "req-2", "kitchen"))
        .await;
    assert!(!fixture.stack.printing.queue("kitchen").unwrap().is_paused());
    assert_eq!(
        fixture.last_result().message.as_deref(),
        Some("Printing resumed")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clears_a_queue_and_says_how_many_it_cancelled() {
    let fixture = Fixture::new();
    // Deliberately not started, so submitted jobs stay pending and can be counted.
    fixture
        .handle(ServerFrame::ConfigSync(sync(vec![device("kitchen")])))
        .await;
    fixture.handle(dispatch("job-1", "kitchen", "one")).await;
    fixture.handle(dispatch("job-2", "kitchen", "two")).await;
    fixture.sent.clear();

    fixture
        .handle(command(DeviceCommandKind::ClearQueue, "req-1", "kitchen"))
        .await;

    let result = fixture.await_frame(as_result).await;
    assert!(result.ok);
    assert_eq!(result.message.as_deref(), Some("Cancelled 2 queued job(s)"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prints_a_test_page_on_request() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture
        .handle(command(DeviceCommandKind::Test, "req-1", "kitchen"))
        .await;

    fixture.await_written("FenPOS test page").await;
    let result = fixture.await_frame(as_result).await;
    assert!(result.ok);
    assert!(
        result
            .message
            .as_deref()
            .unwrap()
            .starts_with("Queued test page "),
        "{result:?}"
    );
}

/// The page is composed here, but the server records it, so it must report under the server's
/// id like any dispatched job. That report is what puts it in the Jobs tab.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prints_a_test_page_under_the_job_the_server_recorded() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture
        .handle(command_for_job(
            DeviceCommandKind::Test,
            "req-1",
            "kitchen",
            Some("job-test"),
        ))
        .await;

    fixture.await_written("FenPOS test page").await;
    let result = fixture.await_frame(as_result).await;
    assert!(result.ok);
    assert!(
        result
            .message
            .as_deref()
            .unwrap()
            .starts_with("Queued test page job-test ("),
        "{result:?}"
    );
    let completed = fixture.await_update("job-test", JobState::Completed).await;
    assert!(completed.lines.is_some());
    assert!(completed.bytes.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prints_a_recorded_test_page_only_once() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture
        .handle(command_for_job(
            DeviceCommandKind::Test,
            "req-1",
            "kitchen",
            Some("job-test"),
        ))
        .await;
    fixture.await_written("FenPOS test page").await;
    fixture
        .handle(command_for_job(
            DeviceCommandKind::Test,
            "req-2",
            "kitchen",
            Some("job-test"),
        ))
        .await;

    let repeat = fixture.await_frame(as_result).await;
    assert_eq!(repeat.request_id, "req-2");
    assert!(repeat.ok);
    assert_eq!(
        repeat.message.as_deref(),
        Some("Test page job-test was already queued")
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(occurrences(&fixture.written(), "FenPOS test page"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_a_command_for_a_device_it_does_not_have() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.sent.clear();

    fixture
        .handle(command(DeviceCommandKind::Pause, "req-1", "bar"))
        .await;

    let result = fixture.await_frame(as_result).await;
    assert!(!result.ok);
    assert_eq!(
        result.message.as_deref(),
        Some("This agent has no device named 'bar'")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn correlates_every_answer_with_its_request() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.sent.clear();

    fixture
        .handle(command(DeviceCommandKind::Pause, "the-request", "kitchen"))
        .await;

    assert_eq!(
        fixture.await_frame(as_result).await.request_id,
        "the-request"
    );
}

/// A device the registry holds but whose queue never existed answers as unusable rather than
/// with the print service's own wording.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_a_command_for_a_device_with_no_queue_as_unusable() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.stack.registry.apply(vec![device("bar")]);

    fixture
        .handle(command(DeviceCommandKind::Pause, "req-1", "bar"))
        .await;

    let result = fixture.last_result();
    assert!(!result.ok);
    assert_eq!(
        result.message.as_deref(),
        Some("Device 'bar' is not usable on this agent")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connects_and_disconnects_a_device() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    fixture
        .handle(command(DeviceCommandKind::Disconnect, "req-1", "kitchen"))
        .await;
    assert_eq!(
        fixture.last_result().message.as_deref(),
        Some("Disconnected")
    );
    assert!(!fixture.stack.port("kitchen").unwrap().is_open());

    fixture
        .handle(command(DeviceCommandKind::Connect, "req-2", "kitchen"))
        .await;
    let connected = fixture.last_result();
    assert!(connected.ok);
    assert_eq!(connected.message.as_deref(), Some("Connected to COM3"));
}

/// The handler's status carries the diagnosis the operator needs, so a failed connect answers
/// with it rather than with a generic failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_a_failed_connect_with_the_port_status() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture
        .handle(command(DeviceCommandKind::Disconnect, "req-1", "kitchen"))
        .await;
    fixture.stack.ports.set_ports(Vec::new());

    fixture
        .handle(command(DeviceCommandKind::Connect, "req-2", "kitchen"))
        .await;

    let result = fixture.last_result();
    assert!(!result.ok);
    assert_eq!(result.message.as_deref(), Some("Device not found on COM3"));
}

// ---------------------------------------------------------------------
// Outstanding job reporting
// ---------------------------------------------------------------------

/// Empty means this agent holds no outstanding jobs, and the server may settle any it
/// dispatched. `None` means it cannot answer. They must stay distinguishable, or the server loses
/// jobs that are still printing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn returns_an_empty_list_of_outstanding_job_ids_when_none_are_pending() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    assert_eq!(fixture.dispatcher().outstanding_job_ids(), Some(Vec::new()));
}

/// Past the cap the agent cannot name them all in one frame. A truncated list would claim the
/// missing jobs are done when they are not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn returns_none_instead_of_a_truncated_list_when_outstanding_jobs_exceed_the_max() {
    let fixture = Fixture::new();
    let depth = u32::try_from(MAX_REPORTED_OUTSTANDING + 100).unwrap();
    fixture
        .handle(ServerFrame::ConfigSync(sync(vec![device_with_depth(
            "kitchen", depth,
        )])))
        .await;
    // Deliberately not started, so submitted jobs stay pending and count toward outstanding.

    for i in 1..=MAX_REPORTED_OUTSTANDING + 1 {
        fixture
            .handle(dispatch(&format!("job-{i}"), "kitchen", "content"))
            .await;
    }

    assert_eq!(fixture.dispatcher().outstanding_job_ids(), None);
}

// ---------------------------------------------------------------------
// Status reporting
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_device_state_when_configuration_arrives() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;

    let report = fixture.await_frame(as_status).await;
    assert_eq!(report.devices.len(), 1);
    assert_eq!(report.devices[0].name, "kitchen");
    assert_eq!(report.devices[0].queue_depth, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_device_state_after_a_command_changes_it() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.sent.clear();

    fixture
        .handle(command(DeviceCommandKind::Pause, "req-1", "kitchen"))
        .await;

    assert!(fixture.await_frame(as_status).await.devices[0].paused);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_no_devices_when_the_server_removes_them_all() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.sent.clear();

    fixture.handle(ServerFrame::ConfigSync(sync(vec![]))).await;

    assert!(fixture.await_frame(as_status).await.devices.is_empty());
}

// ---------------------------------------------------------------------
// Log forwarding
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwards_a_job_refusal_to_the_server() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.sent.clear();

    fixture.handle(dispatch("job-1", "bar", "Kahvi")).await;

    let line = fixture.await_frame(as_log).await;
    assert_eq!(line.level, LogLevel::Warn);
    assert_eq!(line.message, "Refused job job-1: no device named 'bar'");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwards_an_accepted_job_with_its_device() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.sent.clear();

    fixture.handle(dispatch("job-1", "kitchen", "Kahvi")).await;
    fixture.await_written("Kahvi").await;

    let line = fixture.await_frame(as_log).await;
    assert_eq!(line.device.as_deref(), Some("kitchen"));
    assert!(
        line.message.starts_with("Accepted job job-1 (1 lines, "),
        "{line:?}"
    );
    assert!(!line.at.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwards_a_command_outcome() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.sent.clear();

    fixture
        .handle(command(DeviceCommandKind::Pause, "req-1", "kitchen"))
        .await;

    let line = fixture.await_frame(as_log).await;
    assert_eq!(line.level, LogLevel::Info);
    assert_eq!(line.device.as_deref(), Some("kitchen"));
    assert_eq!(line.message, "device.pause: Printing paused");
}

// ---------------------------------------------------------------------
// Ordering and panic safety
// ---------------------------------------------------------------------

/// The handler task acts on frames strictly in the order they arrive, even when one of them
/// blocks on the port.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handles_frames_from_the_channel_in_order() {
    let fixture = Fixture::new();
    fixture.configure("kitchen").await;
    fixture.sent.clear();
    fixture
        .stack
        .ports
        .set_write_mode(WriteMode::Stall(Duration::from_millis(300)));
    let (tx, rx) = mpsc::channel(8);
    let task = tokio::spawn(fixture.dispatcher().clone().run(rx));

    tx.send(raw("req-1", "kitchen", "QUJD")).await.unwrap();
    tx.send(command(DeviceCommandKind::Pause, "req-2", "kitchen"))
        .await
        .unwrap();
    tx.send(raw("req-3", "kitchen", "QUJD")).await.unwrap();
    drop(tx);
    tokio::time::timeout(PATIENCE, task)
        .await
        .expect("the handler task did not finish")
        .unwrap();

    let order: Vec<String> = fixture
        .frames()
        .iter()
        .filter_map(as_result)
        .map(|result| result.request_id)
        .collect();
    assert_eq!(order, ["req-1", "req-2", "req-3"]);
}

/// A panic while acting on one frame is a bug, not a reason to stop acting on the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keeps_handling_frames_after_one_panics() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let fixture = Fixture::over(Stack::with_apply_hook(Arc::new(move || {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("configuration callback failed");
        }
    })));
    let (tx, rx) = mpsc::channel(8);
    let task = tokio::spawn(fixture.dispatcher().clone().run(rx));

    tx.send(ServerFrame::ConfigSync(sync(vec![device("kitchen")])))
        .await
        .unwrap();
    tx.send(ServerFrame::ConfigSync(sync(vec![device("kitchen")])))
        .await
        .unwrap();
    drop(tx);
    tokio::time::timeout(PATIENCE, task)
        .await
        .expect("the handler task did not finish")
        .expect("the handler task panicked");

    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.stack.registry.size(), 1);
}

/// A sender that panics on job updates. The job listener runs on the queue's worker thread, and
/// a panic escaping it would take the worker down and leave every later job unprinted.
struct PanickingSender;

impl FrameSender for PanickingSender {
    fn send(&self, frame: AgentFrame) -> bool {
        if matches!(frame, AgentFrame::JobUpdate(_)) {
            panic!("the link failed");
        }
        true
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_report_does_not_stop_the_queue() {
    let stack = Stack::new();
    stack.dispatcher.attach(Arc::new(PanickingSender));
    stack
        .dispatcher
        .handle(ServerFrame::ConfigSync(sync(vec![device("kitchen")])))
        .await;
    stack.printing.start();

    stack
        .dispatcher
        .handle(dispatch("job-1", "kitchen", "first"))
        .await;
    stack
        .dispatcher
        .handle(dispatch("job-2", "kitchen", "second"))
        .await;

    let deadline = Instant::now() + PATIENCE;
    while occurrences(&stack.ports.written(), "second") == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(occurrences(&stack.ports.written(), "first"), 1);
    assert_eq!(occurrences(&stack.ports.written(), "second"), 1);
}

// ---------------------------------------------------------------------
// Dropped devices
// ---------------------------------------------------------------------

/// The registry drops a name sent more than once and a device whose settings no printer can
/// use, and reports both in one list. The warning has to be true for either reason.
#[test]
fn words_the_dropped_device_warning_for_both_reasons() {
    assert_eq!(dropped_devices_message(&[]), None);
    assert_eq!(
        dropped_devices_message(&["kitchen".to_string(), "bar".to_string()]).as_deref(),
        Some(
            "The server sent more than one device called kitchen, bar, or settings for one that \
             no printer can use. Only the last usable entry for each name is configured."
        )
    );
}
