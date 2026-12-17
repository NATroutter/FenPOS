//! Starts the agent in the current directory and runs it until it is asked to stop.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use fenpos_agent::agent::{Agent, AgentOptions};
use fenpos_agent::logging;
use fenpos_agent::serial::system::SystemPorts;

/// Threads for async work. Two are plenty, because everything that blocks (serial writes,
/// applying a configuration, draining queues) runs on threads of its own.
const WORKER_THREADS: usize = 2;

/// How long leftover background work is given once the agent has shut down, before the process
/// exits anyway.
const RUNTIME_SHUTDOWN: Duration = Duration::from_secs(2);

/// Whether an interactive console is reading the terminal.
///
/// A console owns Ctrl-C at its own prompt, so with one running only SIGTERM, Ctrl-Break and the
/// console's own stop command end the agent. This build has no console, so Ctrl-C stops the agent
/// wherever it comes from.
const CONSOLE: bool = false;

fn main() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORKER_THREADS)
        .thread_name("fenpos-agent-runtime")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("Could not start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let code = runtime.block_on(run());
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN);
    code
}

async fn run() -> ExitCode {
    let work_dir = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("Could not read the working directory: {e}");
            return ExitCode::FAILURE;
        }
    };
    let options = AgentOptions {
        work_dir,
        provider: Arc::new(SystemPorts::new()),
        env: Box::new(|name| std::env::var(name).ok()),
    };
    let Ok(agent) = Agent::start(options).await else {
        // The reason is already in the log.
        logging::flush();
        return ExitCode::FAILURE;
    };

    let stopping = agent.clone();
    tokio::spawn(async move {
        if stop_requested(!CONSOLE).await {
            stopping.shutdown().await;
        }
    });

    agent.wait().await;
    ExitCode::SUCCESS
}

/// Waits for SIGTERM, or SIGINT when `interrupt` is set. Returns false if no handler could be
/// installed, in which case nothing here will ever ask the agent to stop.
#[cfg(unix)]
async fn stop_requested(interrupt: bool) -> bool {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = match signal(SignalKind::terminate()) {
        Ok(terminate) => Some(terminate),
        Err(e) => {
            logging::error(&format!("Could not listen for SIGTERM: {e}"));
            None
        }
    };
    let mut interrupted = if interrupt {
        match signal(SignalKind::interrupt()) {
            Ok(interrupted) => Some(interrupted),
            Err(e) => {
                logging::error(&format!("Could not listen for SIGINT: {e}"));
                None
            }
        }
    } else {
        None
    };
    if terminate.is_none() && interrupted.is_none() {
        return false;
    }
    tokio::select! {
        Some(()) = async { terminate.as_mut()?.recv().await } => {}
        Some(()) = async { interrupted.as_mut()?.recv().await } => {}
        else => return false,
    }
    true
}

/// Waits for Ctrl-Break, or Ctrl-C when `interrupt` is set. Returns false if no handler could be
/// installed, in which case nothing here will ever ask the agent to stop.
#[cfg(windows)]
async fn stop_requested(interrupt: bool) -> bool {
    use tokio::signal::windows;

    let mut ctrl_break = match windows::ctrl_break() {
        Ok(ctrl_break) => Some(ctrl_break),
        Err(e) => {
            logging::error(&format!("Could not listen for Ctrl-Break: {e}"));
            None
        }
    };
    let mut ctrl_c = if interrupt {
        match windows::ctrl_c() {
            Ok(ctrl_c) => Some(ctrl_c),
            Err(e) => {
                logging::error(&format!("Could not listen for Ctrl-C: {e}"));
                None
            }
        }
    } else {
        None
    };
    if ctrl_break.is_none() && ctrl_c.is_none() {
        return false;
    }
    tokio::select! {
        Some(()) = async { ctrl_break.as_mut()?.recv().await } => {}
        Some(()) = async { ctrl_c.as_mut()?.recv().await } => {}
        else => return false,
    }
    true
}

#[cfg(not(any(unix, windows)))]
async fn stop_requested(_interrupt: bool) -> bool {
    false
}
