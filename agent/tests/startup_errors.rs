//! Failures found before logging exists still reach the log file.
//!
//! `main` installs the stop-signal handlers before the agent starts, which is before the log file
//! is opened, so a handler that cannot be installed has nowhere to be written at that point. The
//! text is handed to the agent instead, which writes it as soon as logging is up. This test is its
//! own binary because the logger is process wide.

mod support;

use std::sync::Arc;
use std::time::Duration;

use fenpos_agent::agent::{Agent, AgentOptions};
use fenpos_agent::logging;
use fenpos_agent::serial::system::PortProvider;
use support::fake_link_server::TempDir;
use support::fake_ports::FakePorts;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failures_found_before_logging_started_are_written_to_the_log_file() {
    let dir = TempDir::new("startup-errors");
    let ports = FakePorts::new(Vec::new());
    let provider: Arc<dyn PortProvider> = ports;

    let agent = tokio::time::timeout(
        Duration::from_secs(15),
        Agent::start(AgentOptions {
            work_dir: dir.path().to_path_buf(),
            provider,
            env: Box::new(|_| None),
            startup_errors: vec!["Could not listen for SIGTERM: test".to_string()],
        }),
    )
    .await
    .expect("the agent started in time")
    .expect("the agent started");

    agent.shutdown().await;
    logging::flush();

    let mut text = String::new();
    for entry in std::fs::read_dir(dir.path().join("logs"))
        .expect("the log directory exists")
        .flatten()
    {
        text.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
    }
    assert!(
        text.contains("Could not listen for SIGTERM: test"),
        "the early failure is missing from the log file: {text}"
    );
}
