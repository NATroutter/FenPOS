//! Ports FakeLinkServerTest. The harness has to be trustworthy before anything is concluded from
//! it, so this proves the handshake completes and a real link client talks to it in both
//! directions.

mod support;

use std::time::Duration;

use fenpos_agent::link::agent_info::AgentInfo;
use fenpos_agent::link::client::LinkClient;
use fenpos_agent::link::frames::{PROTOCOL_VERSION, ServerFrame};
use support::fake_link_server::{FakeLinkServer, paired_store};
use tokio::sync::mpsc;

const PATIENCE: Duration = Duration::from_secs(10);

fn info() -> AgentInfo {
    AgentInfo {
        agent_version: "1.0.0-test".to_string(),
        platform: "TestOS x64".to_string(),
        hostname: "test-host".to_string(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completes_the_handshake_and_receives_the_agents_hello() {
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("harness-hello", &server.uri(), "token");
    let (frames, _handled) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);

    client.start();

    let hello = server
        .await_frame(PATIENCE)
        .await
        .expect("no hello arrived");
    assert!(hello.contains("\"type\":\"hello\""), "{hello}");
    assert!(
        hello.contains(&format!("\"protocolVersion\":{PROTOCOL_VERSION}")),
        "{hello}"
    );
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delivers_a_frame_from_the_server_to_the_handler() {
    let server = FakeLinkServer::start().await;
    let (_dir, store) = paired_store("harness-deliver", &server.uri(), "token");
    let (frames, mut handled) = mpsc::channel(4);
    let client = LinkClient::new(store, info(), frames);
    client.start();
    server
        .await_frame(PATIENCE)
        .await
        .expect("no hello arrived");

    server.send(r#"{"type":"config.sync","devices":[],"assets":[]}"#);

    let frame = tokio::time::timeout(PATIENCE, handled.recv())
        .await
        .expect("no frame reached the handler")
        .expect("the link closed the channel");
    assert!(matches!(frame, ServerFrame::ConfigSync(_)), "{frame:?}");
    client.shutdown().await;
}
