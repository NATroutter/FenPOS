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

    // Started last, so its prompt appears once the startup log has settled.
    agent.start_console();

    let stopping = agent.clone();
    let console = agent.clone();
    tokio::spawn(async move {
        if stop_requested(move || console.console_running()).await {
            stopping.shutdown().await;
        }
    });

    agent.wait().await;
    ExitCode::SUCCESS
}

/// Waits for a request to stop: SIGTERM or Ctrl-Break always, SIGINT or Ctrl-C only while
/// `console_running` says no console is reading the terminal. Returns false if no handler could
/// be installed, in which case nothing here will ever ask the agent to stop.
///
/// A console owns Ctrl-C. At its prompt the key reaches it as a keystroke and is ignored, so an
/// operator cannot stop a printer daemon by reflex. Between prompts, while a command runs, the
/// same key arrives here as a signal, and is ignored for the same reason. The interrupt handler
/// stays installed either way, because without one the signal's default action ends the process.
/// With no console, as in a container started without a terminal, Ctrl-C stops the agent.
#[cfg(unix)]
async fn stop_requested(console_running: impl Fn() -> bool) -> bool {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = match signal(SignalKind::terminate()) {
        Ok(terminate) => Some(terminate),
        Err(e) => {
            logging::error(&format!("Could not listen for SIGTERM: {e}"));
            None
        }
    };
    let mut interrupted = match signal(SignalKind::interrupt()) {
        Ok(interrupted) => Some(interrupted),
        Err(e) => {
            logging::error(&format!("Could not listen for SIGINT: {e}"));
            None
        }
    };
    loop {
        tokio::select! {
            Some(()) = async { terminate.as_mut()?.recv().await } => return true,
            Some(()) = async { interrupted.as_mut()?.recv().await } => {
                if !console_running() {
                    return true;
                }
            }
            else => return false,
        }
    }
}

/// Waits for a request to stop: Ctrl-Break always, Ctrl-C only while `console_running` says no
/// console is reading the terminal. Returns false if no handler could be installed, in which case
/// nothing here will ever ask the agent to stop.
///
/// The Ctrl-C handler stays installed while a console runs, for the reason the Unix version gives.
#[cfg(windows)]
async fn stop_requested(console_running: impl Fn() -> bool) -> bool {
    use tokio::signal::windows;

    let mut ctrl_break = match windows::ctrl_break() {
        Ok(ctrl_break) => Some(ctrl_break),
        Err(e) => {
            logging::error(&format!("Could not listen for Ctrl-Break: {e}"));
            None
        }
    };
    let mut ctrl_c = match windows::ctrl_c() {
        Ok(ctrl_c) => Some(ctrl_c),
        Err(e) => {
            logging::error(&format!("Could not listen for Ctrl-C: {e}"));
            None
        }
    };
    loop {
        tokio::select! {
            Some(()) = async { ctrl_break.as_mut()?.recv().await } => return true,
            Some(()) = async { ctrl_c.as_mut()?.recv().await } => {
                if !console_running() {
                    return true;
                }
            }
            else => return false,
        }
    }
}

#[cfg(not(any(unix, windows)))]
async fn stop_requested(_console_running: impl Fn() -> bool) -> bool {
    false
}
