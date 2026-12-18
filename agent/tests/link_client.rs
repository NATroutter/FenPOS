//! The link client, and what the link does around it: the endpoint rule, the unpair
//! close, reconnecting, the upgrade headers, the outbound limits and stopping.
//!
//! What the link says while it cannot connect is asserted as behaviour rather than left to review,
//! because an operator diagnosing an outage is reading exactly that stretch of log, and a missing
//! line there costs more than a repeated one.
//!
//! The console sink is process wide, so every test here takes the same gate and clears the
//! captured lines first. The tests in this binary therefore run one at a time.

mod support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use fenpos_agent::enums::{JobState, LogLevel};
use fenpos_agent::link::FrameSender;
use fenpos_agent::link::agent_info::AgentInfo;
use fenpos_agent::link::client::{
    LinkClient, LinkState, MAX_CLOSE_REASON_BYTES, MAX_OUTBOUND_FRAME_BYTES, endpoint_for,
    truncate_close_reason,
};
use fenpos_agent::link::codec;
use fenpos_agent::link::frames::{
    AgentFrame, CommandResult, JobUpdate, LogLine, ServerFrame, StatusReport,
};
use fenpos_agent::util::text::safe;
use support::dispatcher_stack::Stack;
use support::fake_link_server::{FakeLinkServer, paired_store, unpaired_store};
use support::fake_ports::WriteMode;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

/// How long a test waits for something the fake server or the link should produce quickly.
const PATIENCE: Duration = Duration::from_secs(10);

/// How far past the old cutoff to run. A throttle that reported the first five failures and then
/// one in thirty would pass a run that stops at five.
const ATTEMPTS_TO_PROVE: usize = 10;

/// A retry delay with the waiting taken out, so ten attempts take milliseconds.
const IMPATIENT: Duration = Duration::from_millis(1);

// ---------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------

fn console() -> Arc<Mutex<Vec<String>>> {
    static LINES: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    LINES
        .get_or_init(|| {
            let lines = Arc::new(Mutex::new(Vec::new()));
            let sink = lines.clone();
            fenpos_agent::logging::set_console_sink(Box::new(move |line| {
                sink.lock().unwrap().push(line.to_string());
            }));
            lines
        })
        .clone()
}

/// Takes the gate every test in this binary shares, and starts it with an empty log.
async fn exclusive() -> tokio::sync::MutexGuard<'static, ()> {
    static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let guard = GATE.lock().await;
    console().lock().unwrap().clear();
    guard
}

fn lines() -> Vec<String> {
    console().lock().unwrap().clone()
}

fn matching(fragment: &str) -> Vec<String> {
    lines()
        .into_iter()
        .filter(|line| line.contains(fragment))
        .collect()
}

/// Waits until the log holds at least `count` lines containing `fragment`.
async fn await_lines(fragment: &str, count: usize) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline {
        let found = matching(fragment);
        if found.len() >= count {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "timed out waiting for {count} lines containing '{fragment}', saw {:#?}",
        lines()
    );
}

async fn await_state(client: &LinkClient, expected: LinkState) {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while tokio::time::Instant::now() < deadline {
        if client.state() == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("state stayed {:?}, expected {expected:?}", client.state());
}

fn info() -> AgentInfo {
    AgentInfo {
        agent_version: "1.0.0-test".to_string(),
        platform: "TestOS x64".to_string(),
        hostname: "test-host".to_string(),
    }
}

/// A listener that accepts each connection and closes it at once, so every attempt fails
/// immediately. A port with no listener at all is slow to refuse on some systems.
async fn slamming_door() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            drop(stream);
        }
    });
    (port, task)
}

async fn await_frame(server: &FakeLinkServer) -> String {
    server
        .await_frame(PATIENCE)
        .await
        .expect("no frame arrived")
}

fn parse(json: &str) -> serde_json::Value {
    serde_json::from_str(json).unwrap()
}

// ---------------------------------------------------------------------
// Core link behaviour
// ---------------------------------------------------------------------

/// Reports failure after failure, past the point an old throttle would have gone quiet. Each line
/// names which attempt it was, so a gap in the middle is visible.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_every_failed_attempt_rather_than_falling_silent() {
    let _gate = exclusive().await;
    let (port, door) = slamming_door().await;
    let (_dir, store) = paired_store("every", &format!("http://127.0.0.1:{port}"), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::with_retry_delay(store, info(), frames, IMPATIENT);
    client.start();

    let prefix = format!("Could not connect to ws://127.0.0.1:{port}/api/agent-link");
    let failures = await_lines(&prefix, ATTEMPTS_TO_PROVE).await;
    for attempt in 1..=ATTEMPTS_TO_PROVE {
        let line = &failures[attempt - 1];
        assert!(
            line.contains(&format!("attempt {attempt} since the last success")),
            "{line}"
        );
    }
    assert!(client.failed_attempts() >= ATTEMPTS_TO_PROVE as u64);
    client.shutdown().await;
    door.abort();
}

/// The wait between attempts is stated, so a quiet minute is never unexplained.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn says_how_long_it_will_wait_before_the_next_attempt() {
    let _gate = exclusive().await;
    let (port, door) = slamming_door().await;
    let (_dir, store) = paired_store("wait", &format!("http://127.0.0.1:{port}"), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::with_retry_delay(store, info(), frames, IMPATIENT);
    client.start();

    let waits = await_lines("Next connection attempt in", ATTEMPTS_TO_PROVE).await;
    assert!(waits.len() >= ATTEMPTS_TO_PROVE);
    assert!(
        waits[0].contains("Next connection attempt in 1ms"),
        "{}",
        waits[0]
    );
    client.shutdown().await;
    door.abort();
}

/// A frame that cannot go anywhere is recorded rather than dropped on the floor.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_a_frame_it_could_not_send_because_the_link_is_down() {
    let _gate = exclusive().await;
    let (_dir, store) = paired_store("down", "http://127.0.0.1:1", "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);

    let sent = client.send(AgentFrame::StatusReport(StatusReport {
        devices: Vec::new(),
    }));

    assert!(!sent);
    let dropped = matching("Dropped status.report");
    assert_eq!(dropped.len(), 1, "{:#?}", lines());
    assert!(
        dropped[0].contains("the link is down. The server settles this on the next handshake."),
        "{}",
        dropped[0]
    );
}

/// While a handler is busy the socket must still be read, or the server's liveness check fires
/// and it closes the link, taking every printer behind this agent offline for one slow write.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_a_ping_while_a_frame_is_still_being_handled() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("ping", &server.uri(), "token");
    let (frames, mut handled) = mpsc::channel(4);
    let (handling_tx, mut handling) = mpsc::channel::<()>(1);
    let release = Arc::new(tokio::sync::Notify::new());
    let held = release.clone();
    let handler = tokio::spawn(async move {
        while let Some(_frame) = handled.recv().await {
            let _ = handling_tx.send(()).await;
            held.notified().await;
        }
    });
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    server.send(r#"{"type":"config.sync","devices":[],"assets":[]}"#);
    tokio::time::timeout(PATIENCE, handling.recv())
        .await
        .expect("the handler never ran");

    server.send_ping();

    assert!(
        server.await_pong(Duration::from_secs(2)).await,
        "no pong while a handler was busy: the socket is not being read"
    );
    release.notify_one();
    client.shutdown().await;
    handler.abort();
}

/// The server pings on a fixed heartbeat and terminates a link that does not answer. After an
/// outage it sends a configuration and then every pending job at once, so frames pile up behind
/// one slow handler. The socket must still be read while they wait, and they must still arrive in
/// the order they were sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_a_ping_while_many_frames_wait_behind_a_busy_handler() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("backlog", &server.uri(), "token");
    let (frames, mut handled) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    let held = 8;
    for i in 1..=held {
        server.send(format!(r#"{{"type":"job.cancel","jobId":"j{i}"}}"#));
    }
    server.send_ping();

    assert!(
        server.await_pong(Duration::from_secs(2)).await,
        "no pong while frames waited for the handler: the socket is not being read"
    );
    for i in 1..=held {
        let frame = tokio::time::timeout(PATIENCE, handled.recv())
            .await
            .expect("a held frame was never delivered")
            .expect("the link closed the channel");
        let ServerFrame::JobCancel { job_id } = frame else {
            panic!("unexpected frame {frame:?}");
        };
        assert_eq!(job_id, format!("j{i}"));
    }
    assert_eq!(server.connections(), 1);
    client.shutdown().await;
}

/// Frames held for the handler are bounded. A server that outruns the agent without limit gets
/// the link closed, and the agent reconnects as it would after any other close.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closes_and_reconnects_when_unhandled_frames_pass_the_limit() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("overrun", &server.uri(), "token");
    let (frames, _handled) = mpsc::channel(1);
    let frame = r#"{"type":"job.cancel","jobId":"j1"}"#;
    let client = LinkClient::with_pending_limit(store, info(), frames, IMPATIENT, frame.len() * 5);
    client.start();
    await_frame(&server).await;

    for _ in 0..10 {
        server.send(frame);
    }

    let refused = await_lines("frames the dispatcher has not taken", 1).await;
    assert!(refused[0].contains("Closing the link"), "{}", refused[0]);
    let close = server.await_close(PATIENCE).await.expect("no close frame");
    assert_eq!(close.code, 1000);
    assert_eq!(close.reason, "too many unhandled frames");
    assert!(server.await_connections(2, PATIENCE).await, "no reconnect");
    client.shutdown().await;
}

/// The close reason comes from the far end of the socket. Unescaped, a newline in one lets it
/// forge what reads as a second, unrelated log entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn escapes_the_servers_close_reason_before_logging_it() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("reason", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    server.close(4000, "forged\nline {RED}");

    let lost = await_lines("Link lost", 1).await;
    assert!(!lost[0].contains("forged\n"), "{}", lost[0]);
    assert!(lost[0].contains(&safe("forged\nline")), "{}", lost[0]);
    assert!(lost[0].contains(&safe("{RED}")), "{}", lost[0]);
    assert!(
        lost[0].contains("closed by the server (4000: "),
        "{}",
        lost[0]
    );
    client.shutdown().await;
}

/// The server has no other way to learn that a job it dispatched is no longer being worked on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn names_the_jobs_it_still_holds_in_its_hello() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("outstanding", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.outstanding_jobs(Box::new(|| {
        Some(vec!["job-a".to_string(), "job-b".to_string()])
    }));
    client.start();

    let hello = await_frame(&server).await;
    assert!(
        hello.contains(r#""outstanding":["job-a","job-b"]"#),
        "{hello}"
    );
    client.shutdown().await;
}

/// An agent that cannot answer the question says nothing rather than guessing. An absent field
/// means "no information", so the server settles nothing on the strength of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn omits_outstanding_when_it_has_no_answer() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("no-answer", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.outstanding_jobs(Box::new(|| None));
    client.start();

    let hello = await_frame(&server).await;
    assert!(!hello.contains("outstanding"), "{hello}");
    client.shutdown().await;
}

/// The server reads the first frame of a connection as its handshake. A frame another thread
/// sends while the hello is still being built must neither overtake it nor be lost: the hello's
/// list of outstanding jobs was read before the frame, so the server learns of the frame's news
/// only from the frame itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_sent_while_the_hello_is_built_follows_it() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("hello-first", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    let link: Arc<OnceLock<Weak<LinkClient>>> = Arc::new(OnceLock::new());
    let early = link.clone();
    let taken = Arc::new(AtomicBool::new(false));
    let reported = taken.clone();
    client.outstanding_jobs(Box::new(move || {
        // A print worker reporting a job at the moment the hello is being built. The list is
        // read first, so the frame is sent after the snapshot and before anything is published.
        let snapshot = Some(Vec::new());
        if let Some(client) = early.get().and_then(Weak::upgrade) {
            let sent = client.send(log_line("sent while the hello was being built".to_string()));
            reported.store(sent, Ordering::SeqCst);
        }
        snapshot
    }));
    link.set(Arc::downgrade(&client)).unwrap();
    client.start();

    let first = await_frame(&server).await;
    assert!(first.contains("\"type\":\"hello\""), "{first}");
    let second = await_frame(&server).await;
    assert!(
        second.contains("sent while the hello was being built"),
        "{second}"
    );
    assert!(taken.load(Ordering::SeqCst), "send reported the frame lost");
    client.shutdown().await;
}

/// Whether the bytes of client to server websocket frames in `bytes` include a complete close
/// frame. Client frames are always masked.
fn holds_close_frame(bytes: &[u8]) -> bool {
    let mut at = 0;
    while at + 2 <= bytes.len() {
        let opcode = bytes[at] & 0x0f;
        let (header, length) = match bytes[at + 1] & 0x7f {
            126 if at + 4 <= bytes.len() => (
                4,
                usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]])),
            ),
            126 => return false,
            127 if at + 10 <= bytes.len() => (
                10,
                u64::from_be_bytes(bytes[at + 2..at + 10].try_into().unwrap()) as usize,
            ),
            127 => return false,
            short => (2, usize::from(short)),
        };
        let end = at + header + 4 + length;
        if end > bytes.len() {
            return false;
        }
        if opcode == 0x8 {
            return true;
        }
        at = end;
    }
    false
}

/// The server has forgotten the credential whether or not a stop arrives while the agent is
/// finishing the close, so a stop racing a 4003 must not lose the unpair.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unpair_close_is_still_reported_when_a_stop_races_it() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    let _gate = exclusive().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (closed_tx, closed) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        socket
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::from(4003),
                reason: "agent unpaired".into(),
            })))
            .await
            .unwrap();
        // The websocket layer is never read, so the agent spends its whole close timeout finishing
        // the close. The raw stream is read instead, to see the agent answer the close frame. That
        // answer is only sent once the agent has read the 4003.
        let stream = socket.get_mut();
        let mut seen = Vec::new();
        let mut chunk = [0u8; 1024];
        while !holds_close_frame(&seen) {
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "the agent closed without answering the close");
            seen.extend_from_slice(&chunk[..n]);
        }
        let _ = closed_tx.send(());
        std::future::pending::<()>().await;
    });
    let (_dir, store) = paired_store("unpair-race", &format!("http://127.0.0.1:{port}"), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    let unpaired = Arc::new(AtomicUsize::new(0));
    let count = unpaired.clone();
    client.on_unpaired(Box::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    }));
    client.start();
    tokio::time::timeout(PATIENCE, closed)
        .await
        .expect("the agent never answered the close")
        .unwrap();

    client.stop("operator stop");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while unpaired.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(unpaired.load(Ordering::SeqCst), 1);
    assert_eq!(client.state(), LinkState::Stopped);
    server.abort();
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handles_frames_in_the_order_they_arrived() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("order", &server.uri(), "token");
    let (frames, mut handled) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    server.send(r#"{"type":"config.sync","devices":[],"assets":[]}"#);
    server.send(r#"{"type":"job.cancel","jobId":"j1"}"#);
    server.send(r#"{"type":"ports.scan","requestId":"r1"}"#);

    let mut order = Vec::new();
    for _ in 0..3 {
        let frame = tokio::time::timeout(PATIENCE, handled.recv())
            .await
            .expect("a frame did not arrive")
            .expect("the link closed the channel");
        order.push(frame.type_name());
    }
    assert_eq!(order, ["config.sync", "job.cancel", "ports.scan"]);
    client.shutdown().await;
}

/// The transport rule is enforced again where the stored address is used, because the stored
/// value outlives the moment it was written and the bearer token goes out on every attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_to_dial_plain_http_to_something_that_is_not_loopback() {
    let _gate = exclusive().await;
    let (_dir, store) = paired_store("remote", "http://printers.example.com", "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::with_retry_delay(store, info(), frames, IMPATIENT);
    client.start();

    let refused = await_lines("is not usable", 1).await;
    assert!(refused[0].contains("unpair"), "{:#?}", lines());
    assert!(
        refused[0].contains("The stored server address 'http://printers.example.com'"),
        "{}",
        refused[0]
    );
    await_state(&client, LinkState::Idle).await;
    assert!(matching("Could not connect").is_empty(), "{:#?}", lines());
    client.shutdown().await;
}

/// The single exception, and it is a property of the address rather than a setting: traffic to
/// loopback never reaches a network interface.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dials_plain_http_to_loopback() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("loopback", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();

    await_frame(&server).await;
    await_state(&client, LinkState::Connected).await;
    client.shutdown().await;
}

// ---------------------------------------------------------------------
// The endpoint
// ---------------------------------------------------------------------

#[test]
fn maps_https_to_wss_and_appends_the_link_path() {
    assert_eq!(
        endpoint_for("https://h/").unwrap(),
        "wss://h/api/agent-link"
    );
    assert_eq!(
        endpoint_for("https://fenpos.example.com:8443").unwrap(),
        "wss://fenpos.example.com:8443/api/agent-link"
    );
    assert_eq!(endpoint_for("wss://h").unwrap(), "wss://h/api/agent-link");
    assert_eq!(endpoint_for("HTTPS://h").unwrap(), "wss://h/api/agent-link");
}

#[test]
fn maps_http_to_ws_only_for_loopback() {
    assert_eq!(
        endpoint_for("http://127.0.0.1:3000").unwrap(),
        "ws://127.0.0.1:3000/api/agent-link"
    );
    assert_eq!(
        endpoint_for("ws://localhost:3000/").unwrap(),
        "ws://localhost:3000/api/agent-link"
    );
    assert_eq!(
        endpoint_for("http://[::1]:3000").unwrap(),
        "ws://[::1]:3000/api/agent-link"
    );
    assert!(endpoint_for("http://example.com").is_err());
    assert!(endpoint_for("ws://example.com").is_err());
}

/// Judged on the host as typed, the same rule pairing applies, so spellings a URL parser would
/// quietly turn into 127.0.0.1 are refused.
#[test]
fn refuses_loopback_spellings_that_only_a_parser_would_accept() {
    for spelling in [
        "http://0x7f.0.0.1:3000",
        "http://0177.0.0.1:3000",
        "http://0x7f000001:3000",
        "http://%6Cocalhost:3000",
    ] {
        assert!(endpoint_for(spelling).is_err(), "{spelling}");
    }
}

#[test]
fn refuses_any_other_scheme_and_any_unusable_address() {
    assert!(endpoint_for("ftp://h").is_err());
    assert!(endpoint_for("h").is_err());
    assert!(endpoint_for("").is_err());
    assert!(endpoint_for("https://").is_err());
    assert!(endpoint_for("https://h\n.example.com").is_err());
}

#[test]
fn keeps_a_base_path_and_drops_a_query_or_fragment() {
    assert_eq!(
        endpoint_for("https://h/fenpos/").unwrap(),
        "wss://h/fenpos/api/agent-link"
    );
    assert_eq!(
        endpoint_for("https://h/fenpos?x=1#top").unwrap(),
        "wss://h/fenpos/api/agent-link"
    );
}

#[test]
fn says_why_an_address_was_refused() {
    let plain = endpoint_for("http://example.com").unwrap_err();
    assert!(plain.contains("plain HTTP"), "{plain}");
    let scheme = endpoint_for("ftp://h").unwrap_err();
    assert!(scheme.contains("unsupported scheme 'ftp'"), "{scheme}");
}

// ---------------------------------------------------------------------
// Closing and reconnecting
// ---------------------------------------------------------------------

/// The one close that must not be followed by a reconnect: the credential is gone on the server,
/// so every attempt would be refused. Forgetting the stored identity is the handler's business.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_with_code_4003_stops_the_link_and_reports_the_unpair_once() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("unpaired", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::with_retry_delay(store.clone(), info(), frames, IMPATIENT);
    let unpaired = Arc::new(AtomicUsize::new(0));
    let count = unpaired.clone();
    client.on_unpaired(Box::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    }));
    client.start();
    await_frame(&server).await;

    server.close(4003, "agent unpaired");

    await_state(&client, LinkState::Stopped).await;
    await_lines("The server unpaired this agent", 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(unpaired.load(Ordering::SeqCst), 1);
    assert_eq!(server.connections(), 1, "the link reconnected after 4003");
    assert_eq!(client.state(), LinkState::Stopped);
    assert_eq!(client.server_url(), None);
    assert!(store.is_paired(), "the link cleared the store itself");
    assert!(!client.send(AgentFrame::StatusReport(StatusReport {
        devices: Vec::new()
    })));
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn any_other_close_reconnects() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("reconnect", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::with_retry_delay(store, info(), frames, IMPATIENT);
    let unpaired = Arc::new(AtomicUsize::new(0));
    let count = unpaired.clone();
    client.on_unpaired(Box::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    }));
    client.start();
    await_frame(&server).await;

    server.close(1001, "server restarting");

    assert!(server.await_connections(2, PATIENCE).await, "no reconnect");
    let hello = await_frame(&server).await;
    assert!(hello.contains("\"type\":\"hello\""), "{hello}");
    await_state(&client, LinkState::Connected).await;
    assert_eq!(unpaired.load(Ordering::SeqCst), 0);
    assert_eq!(client.failed_attempts(), 0);
    client.shutdown().await;
}

/// The reason goes into a close frame, whose payload the protocol caps at 125 bytes including the
/// two-byte code. A cut lands on a character boundary, never inside one.
#[test]
fn truncates_a_close_reason_to_123_bytes_on_a_character_boundary() {
    assert_eq!(MAX_CLOSE_REASON_BYTES, 123);
    assert_eq!(truncate_close_reason("short"), "short");
    let ascii = "a".repeat(200);
    assert_eq!(truncate_close_reason(&ascii), &ascii[..123]);
    let accented = "é".repeat(100);
    assert_eq!(truncate_close_reason(&accented), "é".repeat(61));
    let euros = "€".repeat(50);
    assert_eq!(truncate_close_reason(&euros), "€".repeat(41));
    let exact = "a".repeat(123);
    assert_eq!(truncate_close_reason(&exact), exact);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_sends_a_normal_close_with_the_reason_cut_to_fit() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("stop", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    client.stop(&"é".repeat(100));

    let close = server
        .await_close(PATIENCE)
        .await
        .expect("no close frame arrived");
    assert_eq!(close.code, 1000);
    assert_eq!(close.reason, "é".repeat(61));
    assert_eq!(client.state(), LinkState::Stopped);
    assert_eq!(client.server_url(), None);
    assert!(!client.send(AgentFrame::StatusReport(StatusReport {
        devices: Vec::new()
    })));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(server.connections(), 1, "the link reconnected after stop");
    client.shutdown().await;
}

/// Stopping does not use the client up, which is what lets unpair followed by pair work in one
/// session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starts_again_after_being_stopped() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("restart", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;
    client.stop("pausing");
    server.await_close(PATIENCE).await.expect("no close frame");

    client.start();

    assert!(
        server.await_connections(2, PATIENCE).await,
        "no second connection"
    );
    await_frame(&server).await;
    await_state(&client, LinkState::Connected).await;
    assert_eq!(client.server_url(), Some(server.uri()));
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_closes_with_the_shutdown_reason_and_returns_promptly() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("shutdown", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    tokio::time::timeout(Duration::from_secs(2), client.shutdown())
        .await
        .expect("shutdown did not return in time");

    let close = server.await_close(PATIENCE).await.expect("no close frame");
    assert_eq!(close.code, 1000);
    assert_eq!(close.reason, "agent shutting down");
    assert_eq!(client.state(), LinkState::Stopped);
}

fn log_line(message: String) -> AgentFrame {
    AgentFrame::Log(LogLine {
        level: LogLevel::Info,
        message,
        device: None,
        at: "2026-09-03T10:00:00.000Z".to_string(),
    })
}

/// Every frame the link accepted before it was stopped goes out, in order, ahead of the close.
/// The last job updates of a shutdown are queued exactly this way, moments before the link stops,
/// and a server that never sees them settles those jobs as lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_sends_every_frame_it_accepted_before_the_close() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("stop-drain", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    let expected: Vec<String> = (0..20).map(|i| format!("queued {i}")).collect();
    for message in &expected {
        assert!(client.send(log_line(message.clone())), "refused {message}");
    }
    client.stop("done");
    assert!(!client.send(log_line("after stop".to_string())));

    let close = server.await_close(PATIENCE).await.expect("no close frame");
    assert_eq!(close.reason, "done");
    let delivered: Vec<String> = server
        .received()
        .iter()
        .filter_map(|text| {
            let frame: serde_json::Value = serde_json::from_str(text).ok()?;
            (frame["type"] == "log")
                .then(|| frame["message"].as_str().unwrap_or_default().to_string())
        })
        .collect();
    assert_eq!(delivered, expected);
    client.shutdown().await;
}

/// A server that stopped reading cannot hold shutdown open: sending what is queued and the close
/// frame share one close timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_finishes_when_the_server_stops_reading() {
    let _gate = exclusive().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let deaf = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        // The upgrade is answered, then the socket is held and never read again.
        let _socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        std::future::pending::<()>().await;
    });
    let (_dir, store) = paired_store("deaf", &format!("http://127.0.0.1:{port}"), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_state(&client, LinkState::Connected).await;

    // Far more than the socket buffers hold, so the writer is stuck in a send when stop arrives.
    let big = "x".repeat(200 * 1024);
    for _ in 0..64 {
        let _ = client.send(log_line(big.clone()));
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(10), client.shutdown())
        .await
        .expect("shutdown hung on a server that stopped reading");
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "shutdown took {:?}",
        started.elapsed()
    );
    assert_eq!(client.state(), LinkState::Stopped);
    deaf.abort();
}

/// With nothing paired there is nothing to connect to, and the state says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stays_unpaired_when_started_without_an_identity() {
    let _gate = exclusive().await;
    let (_dir, store) = unpaired_store("empty");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    assert_eq!(client.state(), LinkState::Unpaired);
    assert_eq!(LinkState::Unpaired.label(), "not paired");

    client.start();
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert_eq!(client.state(), LinkState::Unpaired);
    assert_eq!(client.server_url(), None);
    assert!(matching("Connecting to").is_empty());
    client.shutdown().await;
}

// ---------------------------------------------------------------------
// The upgrade
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn presents_the_token_and_names_itself_in_the_upgrade() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("headers", &server.uri(), "tok-123");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    let upgrade = server.upgrades().remove(0);
    assert_eq!(upgrade.path, "/api/agent-link");
    assert_eq!(upgrade.authorization.as_deref(), Some("Bearer tok-123"));
    assert_eq!(
        upgrade.user_agent.as_deref(),
        Some("FenPOS-Agent/1.0.0-test")
    );
    client.shutdown().await;
}

/// The token authorises every connection this agent will ever make, so it must not reach a log
/// file or a debug dump, whatever happens to the connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn never_puts_the_token_in_a_log_line_or_debug_output() {
    let _gate = exclusive().await;
    let token = "tok-Distinctive-9f8e7d";
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("secret", &server.uri(), token);
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::with_retry_delay(store, info(), frames, IMPATIENT);
    client.start();
    await_frame(&server).await;
    server.close(4000, "again");
    assert!(server.await_connections(2, PATIENCE).await);
    await_frame(&server).await;

    let debug = format!("{client:?}");
    client.shutdown().await;

    assert!(!debug.contains(token), "{debug}");
    for line in lines() {
        assert!(!line.contains(token), "{line}");
    }
}

/// A redirect on the upgrade could move the credential to a host the operator never named, so a
/// 3xx answer fails the attempt instead of being followed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn does_not_follow_a_redirect_on_the_upgrade() {
    let _gate = exclusive().await;
    let target = FakeLinkServer::start().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let location = format!("{}/api/agent-link", target.uri().replace("http", "ws"));
    let redirector = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request).await;
            let reply = format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    let (_dir, store) = paired_store("redirect", &format!("http://127.0.0.1:{port}"), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::with_retry_delay(store, info(), frames, Duration::from_millis(50));
    client.start();

    let refused = await_lines(&format!("ws://127.0.0.1:{port}/api/agent-link"), 1).await;
    assert!(
        refused[0].contains("handshake refused with HTTP 302"),
        "{}",
        refused[0]
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(target.connections(), 0, "the redirect was followed");
    client.shutdown().await;
    redirector.abort();
}

/// Certificates are always checked. A server presenting one this machine does not trust is a
/// failed attempt, reported with what to do about it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_a_server_whose_certificate_is_not_trusted() {
    let _gate = exclusive().await;
    let port = support::fake_pair_server::start_untrusted_tls_server();
    let (_dir, store) = paired_store("untrusted", &format!("https://127.0.0.1:{port}"), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::with_retry_delay(store, info(), frames, Duration::from_millis(50));
    client.start();

    let failed = await_lines(&format!("Could not connect to wss://127.0.0.1:{port}"), 1).await;
    assert!(failed[0].contains("certificate"), "{}", failed[0]);
    assert_eq!(client.state(), LinkState::Connecting);
    client.shutdown().await;
}

// ---------------------------------------------------------------------
// Inbound frames
// ---------------------------------------------------------------------

/// A frame the agent cannot parse is logged and dropped, never fatal. The refusal quotes what the
/// server sent, so it is escaped before it reaches the log.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn escapes_a_refused_frame_before_logging_it_and_keeps_the_link() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("refused", &server.uri(), "token");
    let (frames, mut handled) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    server.send(r#"{"type":"bogus\n{RED}"}"#);
    server.send(r#"{"type":"job.cancel","jobId":"j1"}"#);

    let frame = tokio::time::timeout(PATIENCE, handled.recv())
        .await
        .expect("the valid frame never arrived")
        .unwrap();
    assert!(matches!(frame, ServerFrame::JobCancel { .. }), "{frame:?}");
    let ignored = await_lines("Ignored a frame from the server", 1).await;
    assert!(!ignored[0].contains("bogus\n"), "{}", ignored[0]);
    assert!(ignored[0].contains(&safe("bogus\n{RED}")), "{}", ignored[0]);
    assert_eq!(server.connections(), 1);
    client.shutdown().await;
}

/// A server streaming an unbounded message would exhaust this process's memory before any
/// validation could run, so a message past the cap closes the link instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closes_the_link_on_a_frame_over_the_size_cap_and_reconnects() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("huge", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::with_retry_delay(store, info(), frames, IMPATIENT);
    client.start();
    await_frame(&server).await;

    server.send("x".repeat(codec::MAX_FRAME_BYTES + 1));

    let refused = await_lines("Server sent a frame larger than", 1).await;
    assert!(
        refused[0].contains("Server sent a frame larger than 16777216 bytes; closing the link"),
        "{}",
        refused[0]
    );
    assert!(server.await_connections(2, PATIENCE).await, "no reconnect");
    client.shutdown().await;
}

/// The receiving side going away means nothing is left to act on the server's frames. The reader
/// stops cleanly instead of failing, and the link does not hold a connection it cannot serve.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stops_cleanly_when_nothing_is_left_to_handle_frames() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("orphan", &server.uri(), "token");
    let (frames, handled) = mpsc::channel(4);
    let client = LinkClient::with_retry_delay(store, info(), frames, IMPATIENT);
    client.start();
    await_frame(&server).await;
    drop(handled);

    server.send(r#"{"type":"job.cancel","jobId":"j1"}"#);

    let close = server.await_close(PATIENCE).await.expect("no close frame");
    assert_eq!(close.code, 1000);
    await_state(&client, LinkState::Stopped).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        server.connections(),
        1,
        "the link reconnected with nothing to serve"
    );
    client.shutdown().await;
}

// ---------------------------------------------------------------------
// Outbound frames
// ---------------------------------------------------------------------

/// The server refuses an agent frame over 256 KiB by closing the link, which would take every
/// printer offline for one oversized report. Such a frame is not sent at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_to_send_a_frame_over_256_kib() {
    let _gate = exclusive().await;
    assert_eq!(MAX_OUTBOUND_FRAME_BYTES, 256 * 1024);
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("outbound", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    let log = |message: String| {
        AgentFrame::Log(LogLine {
            level: LogLevel::Info,
            message,
            device: None,
            at: "2026-09-03T10:00:00.000Z".to_string(),
        })
    };
    let overhead = codec::write(&log(String::new())).len();
    let fits = log("x".repeat(MAX_OUTBOUND_FRAME_BYTES - overhead));
    let over = log("x".repeat(MAX_OUTBOUND_FRAME_BYTES - overhead + 1));
    assert_eq!(codec::write(&fits).len(), MAX_OUTBOUND_FRAME_BYTES);

    assert!(!client.send(over));
    let refused = await_lines("Did not send log", 1).await;
    assert!(refused[0].contains("262145 bytes"), "{}", refused[0]);
    assert!(client.send(fits));

    let arrived = await_frame(&server).await;
    assert_eq!(arrived.len(), MAX_OUTBOUND_FRAME_BYTES);
    client.shutdown().await;
}

/// The server caps both messages at 512 characters and refuses a longer one outright, so they are
/// cut to fit rather than lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cuts_job_and_command_messages_to_512_units() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("messages", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    await_frame(&server).await;

    let mut failed = JobUpdate::of("j1", JobState::Failed, "2026-09-03T10:00:00.000Z");
    failed.error_code = Some("write_failed".to_string());
    failed.error_message = Some("😀".repeat(300));
    assert!(client.send(AgentFrame::JobUpdate(failed)));
    assert!(client.send(AgentFrame::CommandResult(CommandResult {
        request_id: "r1".to_string(),
        ok: false,
        message: Some("é".repeat(600)),
    })));
    assert!(client.send(AgentFrame::CommandResult(CommandResult {
        request_id: "r2".to_string(),
        ok: true,
        message: Some("done".to_string()),
    })));

    let update = parse(&await_frame(&server).await);
    assert_eq!(update["errorMessage"].as_str().unwrap(), "😀".repeat(256));
    assert_eq!(update["errorCode"], "write_failed");
    let result = parse(&await_frame(&server).await);
    assert_eq!(result["message"].as_str().unwrap(), "é".repeat(512));
    let short = parse(&await_frame(&server).await);
    assert_eq!(short["message"], "done");
    client.shutdown().await;
}

/// A partial list would be read as "everything else has been abandoned" and settle jobs that are
/// still printing, so a list over the server's cap is not sent at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn omits_an_outstanding_list_over_the_cap() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("too-many", &server.uri(), "token");
    let (frames, _rx) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.outstanding_jobs(Box::new(|| {
        Some(
            (0..=codec::MAX_REPORTED_OUTSTANDING)
                .map(|i| format!("job-{i}"))
                .collect(),
        )
    }));
    client.start();

    let hello = await_frame(&server).await;
    assert!(
        !hello.contains("outstanding"),
        "{}",
        &hello[..200.min(hello.len())]
    );
    client.shutdown().await;
}

// ---------------------------------------------------------------------
// With the real dispatcher behind the link
// ---------------------------------------------------------------------

/// How long the fake printer holds a raw write: longer than the server's ten second heartbeat
/// timeout, so a link that stopped reading while the dispatcher waited would be terminated.
const RAW_STALL: Duration = Duration::from_secs(15);

/// One device on the port the fake system lists, opened as soon as it is configured.
const KITCHEN_SYNC: &str = r#"{"type":"config.sync","assets":[],"devices":[{"name":"kitchen","port":"COM3","baudRate":19200,"dataBits":8,"stopBits":1,"parity":"NONE","flowControl":"NONE","writeTimeoutMs":5000,"autoConnect":true,"autoReconnect":false,"reconnectDelaySeconds":5,"columns":32,"codepage":"CP858","paused":false,"maxQueueDepth":10}]}"#;

/// Reads frames from the client until one contains `fragment`.
async fn await_frame_containing(
    server: &FakeLinkServer,
    fragment: &str,
    timeout: Duration,
) -> String {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let frame = server
            .await_frame(left)
            .await
            .unwrap_or_else(|| panic!("no frame containing '{fragment}' arrived"));
        if frame.contains(fragment) {
            return frame;
        }
    }
}

/// A raw write holds the dispatcher for as long as the port takes. The link keeps reading the
/// socket throughout, so every ping is answered while the write is still going, and the answer to
/// the write follows once it returns, on the same connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_pings_while_a_raw_write_holds_the_dispatcher() {
    let _gate = exclusive().await;
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("raw-stall", &server.uri(), "token");
    let stack = Stack::new();
    let (frames, handled) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    stack.dispatcher.attach(client.clone());
    let handler = tokio::spawn(stack.dispatcher.clone().run(handled));
    client.start();
    await_frame(&server).await;

    server.send(KITCHEN_SYNC);
    await_frame_containing(&server, "status.report", PATIENCE).await;
    stack.ports.set_write_mode(WriteMode::Stall(RAW_STALL));

    let sent = Instant::now();
    server.send(r#"{"type":"raw.write","requestId":"req-1","device":"kitchen","bytes":"QUJD"}"#);
    let ports = stack.ports.clone();
    let started = tokio::task::spawn_blocking(move || ports.await_writes_started(1, PATIENCE))
        .await
        .unwrap();
    assert!(started, "the raw write never reached the port");

    let mut pings = 0;
    while sent.elapsed() + Duration::from_secs(3) < RAW_STALL {
        server.send_ping();
        assert!(
            server.await_pong(Duration::from_secs(2)).await,
            "no pong {:?} into a raw write: the socket is not being read",
            sent.elapsed()
        );
        pings += 1;
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    assert!(pings >= 3, "only {pings} pings fitted inside the write");

    let answer = await_frame_containing(&server, "command.result", RAW_STALL * 2).await;
    assert!(
        sent.elapsed() >= RAW_STALL,
        "the answer came after {:?}, before the write returned",
        sent.elapsed()
    );
    let answer = parse(&answer);
    assert_eq!(answer["requestId"], "req-1");
    assert_eq!(answer["ok"], true);
    assert_eq!(answer["message"], "Wrote 3 bytes");
    assert_eq!(server.connections(), 1);

    client.shutdown().await;
    handler.abort();
}
