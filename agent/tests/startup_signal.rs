//! A stop signal that arrives while the agent is still starting up.
//!
//! Pairing from the environment can hold startup for as long as the server takes to answer. In a
//! container the agent is PID 1, where a signal with no handler is ignored, so a `docker stop`
//! during that wait would hang until Docker gave up and killed it. The handlers are therefore in
//! place before startup begins, and a stop during startup ends the process cleanly.

#![cfg(unix)]

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "fenpos-startup-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sigterm_while_pairing_from_the_environment_stops_the_agent_cleanly() {
    // Accepts the pairing request and never answers it, so startup stays in the pairing step.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let dir = TempDir::new("sigterm");

    let mut agent = Command::new(env!("CARGO_BIN_EXE_fenpos-agent"))
        .current_dir(&dir.0)
        .env("FENPOS_SERVER", format!("http://127.0.0.1:{port}"))
        .env("FENPOS_PAIR_CODE", "AG7K-2M9P-X4TR")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(20);
    let _request = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() > deadline {
                    let _ = agent.kill();
                    panic!("the agent never sent its pairing request");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("accept failed: {e}"),
        }
    };

    let pid = i32::try_from(agent.id()).unwrap();
    // SAFETY: kill only sends a signal to the child this test started.
    assert_eq!(unsafe { nix::libc::kill(pid, nix::libc::SIGTERM) }, 0);

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = agent.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = agent.kill();
            panic!("the agent ignored SIGTERM during startup");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        status.success(),
        "the agent did not exit cleanly on SIGTERM during startup: {status:?}"
    );
}
