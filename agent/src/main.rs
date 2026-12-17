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

    // Listen before the console exists. The handlers are then in place before the first prompt,
    // whichever thread gets going first, and nothing the line editor does around a prompt can
    // leave the process with only the default action, which ends it without a shutdown.
    let signals = StopSignals::listen();

    // Started last, so its prompt appears once the startup log has settled.
    agent.start_console();

    let stopping = agent.clone();
    let console = agent.clone();
    tokio::spawn(async move {
        if signals.requested(move || console.console_running()).await {
            stopping.shutdown().await;
        }
    });

    agent.wait().await;
    ExitCode::SUCCESS
}

/// The signals that ask the agent to stop. SIGTERM or Ctrl-Break always stop it. SIGINT or Ctrl-C
/// stop it only while no console is reading the terminal.
///
/// A console owns Ctrl-C. At its prompt the key reaches it as a keystroke and only clears the
/// line, so an operator cannot stop a printer daemon by reflex. Between prompts, while a command
/// runs, the same key arrives here as a signal, and is ignored for the same reason. The interrupt
/// handler stays installed either way, because without one the signal's default action ends the
/// process. With no console, as in a container started without a terminal, Ctrl-C stops the agent.
struct StopSignals {
    #[cfg(unix)]
    terminate: Option<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    interrupt: Option<tokio::signal::unix::Signal>,
    #[cfg(windows)]
    terminate: Option<tokio::signal::windows::CtrlBreak>,
    #[cfg(windows)]
    interrupt: Option<tokio::signal::windows::CtrlC>,
}

impl StopSignals {
    /// Installs the handlers now. A handler that cannot be installed is logged and left out.
    #[cfg(unix)]
    fn listen() -> Self {
        use tokio::signal::unix::{SignalKind, signal};

        Self {
            terminate: installed(signal(SignalKind::terminate()), "SIGTERM"),
            interrupt: installed(signal(SignalKind::interrupt()), "SIGINT"),
        }
    }

    /// Installs the handlers now. A handler that cannot be installed is logged and left out.
    #[cfg(windows)]
    fn listen() -> Self {
        use tokio::signal::windows;

        Self {
            terminate: installed(windows::ctrl_break(), "Ctrl-Break"),
            interrupt: installed(windows::ctrl_c(), "Ctrl-C"),
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn listen() -> Self {
        Self {}
    }

    /// Resolves to true once the agent should stop. Resolves to false if no handler was
    /// installed, in which case nothing here will ever ask the agent to stop.
    #[cfg(any(unix, windows))]
    async fn requested(mut self, console_running: impl Fn() -> bool) -> bool {
        loop {
            tokio::select! {
                Some(()) = async { self.terminate.as_mut()?.recv().await } => return true,
                Some(()) = async { self.interrupt.as_mut()?.recv().await } => {
                    if !console_running() {
                        return true;
                    }
                }
                else => return false,
            }
        }
    }

    #[cfg(not(any(unix, windows)))]
    async fn requested(self, _console_running: impl Fn() -> bool) -> bool {
        false
    }
}

#[cfg(any(unix, windows))]
fn installed<T>(listener: std::io::Result<T>, name: &str) -> Option<T> {
    match listener {
        Ok(listener) => Some(listener),
        Err(e) => {
            logging::error(&format!("Could not listen for {name}: {e}"));
            None
        }
    }
}
