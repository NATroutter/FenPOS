//! The whole agent, started the way `main` starts it, against a fake server and fake ports.
//!
//! One loopback address serves both halves of the server: the pairing endpoint and the agent
//! link. A small front door reads the first request line of each connection and forwards it to
//! the fake pair server or the fake link server, so the address the agent pairs with is also the
//! one it links to, exactly as with a real server.
//!
//! Logging is process wide, so the tests here run one at a time and each starts from an empty
//! capture.

mod support;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use fenpos_agent::agent::{Agent, AgentOptions, Environment};
use fenpos_agent::link::client::LinkState;
use fenpos_agent::logging;
use fenpos_agent::serial::system::PortProvider;
use serde_json::Value;
use support::fake_link_server::{FakeLinkServer, TempDir};
use support::fake_pair_server::FakePairServer;
use support::fake_ports::{FakePorts, WriteMode, usb_port};
use support::fixtures;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;

const TOKEN: &str = "tok-e2e-0123456789-secret";
const CASE: &str = "text in CP858";

const WELCOME: &str = r#"{"type":"welcome","protocolVersion":4,"agentId":"agent-1","agentName":"Front till","serverTime":"2026-12-17T10:00:00Z"}"#;

const KITCHEN_SYNC: &str = r#"{"type":"config.sync","assets":[],"devices":[{"name":"kitchen","port":"ttyUSB0","baudRate":19200,"dataBits":8,"stopBits":1,"parity":"NONE","flowControl":"NONE","writeTimeoutMs":5000,"autoConnect":true,"autoReconnect":false,"reconnectDelaySeconds":5,"columns":32,"codepage":"CP858","paused":false,"maxQueueDepth":10}]}"#;

/// One test at a time, because the log target and the console sink belong to the process.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Every console line logged in this process since the last [`captured`] reset.
fn captured() -> &'static Arc<Mutex<Vec<String>>> {
    static LINES: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    LINES.get_or_init(|| {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = lines.clone();
        logging::set_console_sink(Box::new(move |line: &str| {
            sink.lock().unwrap().push(line.to_string());
        }));
        lines
    })
}

fn reset_capture() {
    captured().lock().unwrap().clear();
}

fn lines() -> Vec<String> {
    captured().lock().unwrap().clone()
}

fn logged(text: &str) -> bool {
    lines().iter().any(|line| line.contains(text))
}

/// Forwards each connection to the link server when it asks for the link path, and to the pair
/// server otherwise.
struct FrontDoor {
    port: u16,
    task: JoinHandle<()>,
}

impl FrontDoor {
    async fn start(pair_port: u16, link_port: u16) -> FrontDoor {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let _ = forward(stream, pair_port, link_port).await;
                });
            }
        });
        FrontDoor { port, task }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for FrontDoor {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn forward(mut client: TcpStream, pair_port: u16, link_port: u16) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(2).any(|pair| pair == b"\r\n") {
        let read = client.read(&mut chunk).await?;
        if read == 0 {
            return Ok(());
        }
        head.extend_from_slice(&chunk[..read]);
    }
    let first_line = String::from_utf8_lossy(&head).to_string();
    let path = first_line.split(' ').nth(1).unwrap_or_default();
    let target = if path.starts_with("/api/agent-link") {
        link_port
    } else {
        pair_port
    };
    let mut upstream = TcpStream::connect(("127.0.0.1", target)).await?;
    upstream.write_all(&head).await?;
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

fn environment(pairs: &[(&str, &str)]) -> Environment {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    Box::new(move |name| map.get(name).cloned())
}

fn options(dir: &Path, ports: Arc<FakePorts>, pairs: &[(&str, &str)]) -> AgentOptions {
    let provider: Arc<dyn PortProvider> = ports;
    AgentOptions {
        work_dir: dir.to_path_buf(),
        provider,
        env: environment(pairs),
        startup_errors: Vec::new(),
    }
}

/// Reads frames the agent sends until `done` has seen what it wants, or the time runs out.
/// Returns every frame read, parsed.
async fn read_until(
    server: &FakeLinkServer,
    within: Duration,
    mut done: impl FnMut(&Value) -> bool,
) -> Vec<Value> {
    let deadline = tokio::time::Instant::now() + within;
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return seen;
        }
        let Some(text) = server.await_frame(left).await else {
            return seen;
        };
        let frame: Value = serde_json::from_str(&text).expect("the agent sent JSON");
        let finished = done(&frame);
        seen.push(frame);
        if finished {
            return seen;
        }
    }
}

fn job_statuses(frames: &[Value], job_id: &str) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| frame["type"] == "job.update" && frame["jobId"] == job_id)
        .map(|frame| frame["status"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn read_logs(dir: &Path) -> String {
    let mut text = String::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("logs")) {
        for entry in entries.flatten() {
            text.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
        }
    }
    text
}

/// An agent that paired from the environment, linked to the fake server and sent its `hello`.
struct Paired {
    agent: Arc<Agent>,
    link: FakeLinkServer,
    ports: Arc<FakePorts>,
    dir: TempDir,
    _pair: FakePairServer,
    _front: FrontDoor,
}

async fn paired(tag: &str) -> Paired {
    let pair = FakePairServer::start().await;
    pair.respond_with_grant("agent-1", "Front till", TOKEN);
    let link = FakeLinkServer::start().await;
    let front = FrontDoor::start(pair.port(), link.port()).await;
    let dir = TempDir::new(tag);
    let ports = FakePorts::new(vec![usb_port("ttyUSB0", Some("A1"))]);

    let server_url = front.url();
    let agent = timeout(
        Duration::from_secs(15),
        Agent::start(options(
            dir.path(),
            ports.clone(),
            &[
                ("FENPOS_SERVER", server_url.as_str()),
                ("FENPOS_PAIR_CODE", "AG7K-2M9P-X4TR"),
                ("HOSTNAME", "till-1"),
            ],
        )),
    )
    .await
    .expect("the agent started in time")
    .expect("the agent started");

    assert!(
        dir.path().join("data").join("identity.json").is_file(),
        "pairing did not store the identity"
    );
    assert!(
        link.await_connections(1, Duration::from_secs(10)).await,
        "the agent never linked to the server it paired with"
    );
    let upgrade = link.upgrades().into_iter().next().unwrap();
    assert_eq!(upgrade.path, "/api/agent-link");
    assert_eq!(
        upgrade.authorization.as_deref(),
        Some(format!("Bearer {TOKEN}").as_str())
    );

    let hello = read_until(&link, Duration::from_secs(5), |frame| {
        frame["type"] == "hello"
    })
    .await;
    assert_eq!(
        hello.last().map(|frame| frame["type"].clone()),
        Some(Value::from("hello")),
        "no hello: {hello:?}"
    );

    Paired {
        agent,
        link,
        ports,
        dir,
        _pair: pair,
        _front: front,
    }
}

/// Polls `done` until it holds or the time runs out.
async fn eventually(within: Duration, done: impl Fn() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    while tokio::time::Instant::now() < deadline {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    done()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairs_from_the_environment_prints_a_dispatched_job_and_shuts_down() {
    let _one_at_a_time = SERIAL.lock().await;
    reset_capture();

    let case = fixtures::load("ir_render.json")
        .into_iter()
        .find(|case| case["name"] == CASE)
        .expect("the ir_render case is in the corpus");
    assert_eq!(case["device"]["columns"], 32);
    assert_eq!(case["device"]["codepage"], "CP858");
    assert!(case["assets"].as_array().unwrap().is_empty());
    let expected = fixtures::hex_decode(case["expect"]["hex"].as_str().unwrap());
    let dispatch = case["frame"].as_str().unwrap().to_string();

    let Paired {
        agent,
        link,
        ports,
        dir,
        _pair,
        _front,
    } = paired("agent-e2e").await;

    link.send(WELCOME);
    link.send(KITCHEN_SYNC);
    link.send(dispatch);

    let frames = read_until(&link, Duration::from_secs(10), |frame| {
        frame["type"] == "job.update"
            && frame["jobId"] == "j1"
            && matches!(
                frame["status"].as_str(),
                Some("COMPLETED" | "FAILED" | "CANCELLED")
            )
    })
    .await;
    // A job is born queued and only its transitions are reported. The server created the row as
    // queued when it dispatched, so there is no QUEUED update to send.
    assert_eq!(
        job_statuses(&frames, "j1"),
        ["PRINTING", "COMPLETED"],
        "frames: {frames:#?}"
    );
    assert!(
        frames.iter().any(|frame| frame["type"] == "log"
            && frame["message"] == "Accepted job j1 (2 lines, 47 bytes)"),
        "the accepted job was not reported: {frames:#?}"
    );
    assert!(
        fixtures::difference(&expected, &ports.written()).is_none(),
        "the printer did not receive the case's payload: {}",
        fixtures::difference(&expected, &ports.written()).unwrap_or_default()
    );
    assert_eq!(agent.registry().size(), 1);
    assert_eq!(agent.link().state(), LinkState::Connected);

    timeout(Duration::from_secs(2), agent.shutdown())
        .await
        .expect("shutdown finished within two seconds");
    timeout(Duration::from_secs(1), agent.wait())
        .await
        .expect("wait() resolved after shutdown");
    // A second call is harmless and immediate.
    timeout(Duration::from_millis(500), agent.shutdown())
        .await
        .expect("a repeated shutdown returned at once");

    assert!(logged("Goodbye"), "no Goodbye in {:#?}", lines());
    assert!(
        read_logs(dir.path()).contains("Goodbye"),
        "the log file was not flushed at shutdown"
    );
    assert_eq!(agent.link().state(), LinkState::Stopped);
    let leaked: Vec<String> = lines()
        .into_iter()
        .filter(|line| line.contains(TOKEN))
        .collect();
    assert!(leaked.is_empty(), "the token reached the log: {leaked:?}");
    assert!(!read_logs(dir.path()).contains(TOKEN));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_with_no_identity_and_no_environment_idles_unpaired() {
    let _one_at_a_time = SERIAL.lock().await;
    reset_capture();

    let dir = TempDir::new("agent-idle");
    let ports = FakePorts::new(vec![usb_port("ttyUSB0", Some("A1"))]);
    let agent = timeout(
        Duration::from_secs(10),
        Agent::start(options(dir.path(), ports, &[])),
    )
    .await
    .expect("the agent started in time")
    .expect("an unpaired agent still starts");

    assert!(
        timeout(Duration::from_millis(1500), agent.wait())
            .await
            .is_err(),
        "an unpaired agent stopped on its own"
    );
    assert_eq!(agent.link().state(), LinkState::Unpaired);
    assert_eq!(agent.registry().size(), 0);
    assert!(agent.pairing().identity().is_none());
    assert!(
        logged("Not paired, and no pairing details in the environment"),
        "no pairing hint in {:#?}",
        lines()
    );

    timeout(Duration::from_secs(2), agent.shutdown())
        .await
        .expect("shutdown finished within two seconds");
    timeout(Duration::from_secs(1), agent.wait())
        .await
        .expect("wait() resolved after shutdown");
    assert!(logged("Goodbye"), "no Goodbye in {:#?}", lines());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remote_unpair_forgets_the_identity_and_the_devices() {
    let _one_at_a_time = SERIAL.lock().await;
    reset_capture();
    let setup = paired("agent-unpaired").await;

    setup.link.send(WELCOME);
    setup.link.send(KITCHEN_SYNC);
    assert!(
        eventually(Duration::from_secs(5), || setup.agent.registry().size()
            == 1)
        .await,
        "the device set never arrived"
    );

    setup.link.close(4003, "agent unpaired");

    let identity = setup.dir.path().join("data").join("identity.json");
    assert!(
        eventually(Duration::from_secs(5), || !identity.exists()
            && setup.agent.registry().size() == 0
            && logged("To pair again"))
        .await,
        "the unpair was not acted on: {:#?}",
        lines()
    );
    assert!(setup.agent.pairing().identity().is_none());
    assert_eq!(setup.agent.link().state(), LinkState::Stopped);
    assert!(setup.agent.connections().device_names().is_empty());

    timeout(Duration::from_secs(2), setup.agent.shutdown())
        .await
        .expect("shutdown finished within two seconds");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_welcome_in_another_protocol_stops_the_link() {
    let _one_at_a_time = SERIAL.lock().await;
    reset_capture();
    let setup = paired("agent-refused").await;

    setup.link.send(
        r#"{"type":"welcome","protocolVersion":5,"agentId":"agent-1","agentName":"Front till","serverTime":"2026-12-17T10:00:00Z"}"#,
    );

    let close = setup
        .link
        .await_close(Duration::from_secs(5))
        .await
        .expect("the agent did not close the link");
    assert_eq!(close.reason, "protocol version mismatch");
    assert_eq!(setup.agent.link().state(), LinkState::Stopped);
    // Stopped, not unpaired: the credential is still good for a server this agent can speak to.
    assert!(setup.agent.pairing().identity().is_some());

    timeout(Duration::from_secs(2), setup.agent.shutdown())
        .await
        .expect("shutdown finished within two seconds");
}

/// The job updates a shutdown produces reach the server before the link closes. Queued jobs are
/// cancelled and the one being written finishes, and the server has no other source for either:
/// without them it would settle all three as lost on the next handshake.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_reports_cancelled_and_finished_jobs_before_closing() {
    let _one_at_a_time = SERIAL.lock().await;
    reset_capture();
    let case = fixtures::load("ir_render.json")
        .into_iter()
        .find(|case| case["name"] == CASE)
        .expect("the ir_render case is in the corpus");
    let frame = case["frame"].as_str().unwrap().to_string();
    let dispatch = |job: &str| frame.replace(r#""jobId":"j1""#, &format!(r#""jobId":"{job}""#));

    let setup = paired("agent-drain").await;
    setup.link.send(WELCOME);
    setup.link.send(KITCHEN_SYNC);
    // Holds the first job mid-write, so the other two wait in the queue.
    setup
        .ports
        .set_write_mode(WriteMode::Stall(Duration::from_millis(800)));
    setup.link.send(dispatch("j1"));
    setup.link.send(dispatch("j2"));
    setup.link.send(dispatch("j3"));

    let accepted = read_until(&setup.link, Duration::from_secs(10), |frame| {
        frame["type"] == "log"
            && frame["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("Accepted job j3"))
    })
    .await;
    assert!(
        accepted.iter().any(|frame| frame["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("Accepted job j3"))),
        "the jobs were not all accepted: {accepted:#?}"
    );
    let ports = setup.ports.clone();
    assert!(
        tokio::task::spawn_blocking(move || ports.await_writes_started(1, Duration::from_secs(5)))
            .await
            .unwrap(),
        "the first job never started printing"
    );

    // Paused while the first job is still being written, so once it finishes the other two stay
    // queued and shutdown cancels them at once. Their updates are queued moments before the link
    // stops, which is the case that matters.
    setup
        .link
        .send(r#"{"type":"device.pause","requestId":"r1","device":"kitchen"}"#);
    let settled = read_until(&setup.link, Duration::from_secs(10), |frame| {
        frame["type"] == "job.update" && frame["jobId"] == "j1" && frame["status"] == "COMPLETED"
    })
    .await;
    assert!(
        settled.iter().any(|frame| frame["type"] == "command.result"
            && frame["requestId"] == "r1"
            && frame["ok"] == true),
        "the pause was not acknowledged: {settled:#?}"
    );
    assert_eq!(
        job_statuses(&settled, "j1").last().map(String::as_str),
        Some("COMPLETED")
    );
    assert!(job_statuses(&settled, "j2").is_empty() && job_statuses(&settled, "j3").is_empty());

    timeout(Duration::from_secs(5), setup.agent.shutdown())
        .await
        .expect("shutdown finished in time");

    let close = setup
        .link
        .await_close(Duration::from_secs(5))
        .await
        .expect("the agent did not close the link");
    assert_eq!(close.reason, "agent shutting down");
    let frames: Vec<Value> = setup
        .link
        .received()
        .iter()
        .map(|text| serde_json::from_str(text).unwrap())
        .collect();
    assert_eq!(
        job_statuses(&frames, "j1"),
        ["PRINTING", "COMPLETED"],
        "{frames:#?}"
    );
    assert_eq!(job_statuses(&frames, "j2"), ["CANCELLED"], "{frames:#?}");
    assert_eq!(job_statuses(&frames, "j3"), ["CANCELLED"], "{frames:#?}");
}
