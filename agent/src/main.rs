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

    // Listen before anything starts. Startup can wait on the server while it pairs from the
    // environment, and in a container this process is PID 1, which ignores a signal it has no
    // handler for, so a stop sent then would otherwise go unheard. The handlers are also in place
    // before the console's first prompt, so nothing the line editor does around a prompt can
    // leave the process with only the default action, which ends it without a shutdown.
    //
    // Logging does not exist yet, so a handler that could not be installed is handed to the agent,
    // which logs it once the log file is open.
    let (mut signals, startup_errors) = StopSignals::listen();
    let options = AgentOptions {
        work_dir,
        provider: Arc::new(SystemPorts::new()),
        env: Box::new(|name| std::env::var(name).ok()),
        startup_errors,
    };

    // No console runs yet, so any stop signal ends startup. Startup is cancelled where it stands,
    // and nothing is printing yet. A pairing cut off before the server redeemed the code is tried
    // again with the same code on the next start. One cut off after the server redeemed it has
    // used up the single-use code without storing a credential, so the next start needs a fresh
    // code.
    let started = tokio::select! {
        started = Agent::start(options) => started,
        true = signals.requested(|| false) => {
            logging::info("Stopped before startup finished");
            logging::flush();
            return ExitCode::SUCCESS;
        }
    };
    let Ok(agent) = started else {
        // The reason is already in the log.
        logging::flush();
        return ExitCode::FAILURE;
    };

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
    /// Installs the handlers now. A handler that cannot be installed is left out and its failure
    /// text is returned for the caller to log once logging is up.
    #[cfg(unix)]
    fn listen() -> (Self, Vec<String>) {
        use tokio::signal::unix::{SignalKind, signal};

        let mut failures = Vec::new();
        let terminate = installed(signal(SignalKind::terminate()), "SIGTERM", &mut failures);
        let interrupt = installed(signal(SignalKind::interrupt()), "SIGINT", &mut failures);
        (
            Self {
                terminate,
                interrupt,
            },
            failures,
        )
    }

    /// Installs the handlers now. A handler that cannot be installed is left out and its failure
    /// text is returned for the caller to log once logging is up.
    #[cfg(windows)]
    fn listen() -> (Self, Vec<String>) {
        use tokio::signal::windows;

        let mut failures = Vec::new();
        let terminate = installed(windows::ctrl_break(), "Ctrl-Break", &mut failures);
        let interrupt = installed(windows::ctrl_c(), "Ctrl-C", &mut failures);
        (
            Self {
                terminate,
                interrupt,
            },
            failures,
        )
    }

    #[cfg(not(any(unix, windows)))]
    fn listen() -> (Self, Vec<String>) {
        (Self {}, Vec::new())
    }

    /// Resolves to true once the agent should stop. Resolves to false if no handler was
    /// installed, in which case nothing here will ever ask the agent to stop.
    ///
    /// Safe to cancel and call again: a signal that arrives in between is held for the next call.
    #[cfg(any(unix, windows))]
    async fn requested(&mut self, console_running: impl Fn() -> bool) -> bool {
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
    async fn requested(&mut self, _console_running: impl Fn() -> bool) -> bool {
        false
    }
}

#[cfg(any(unix, windows))]
fn installed<T>(listener: std::io::Result<T>, name: &str, failures: &mut Vec<String>) -> Option<T> {
    match listener {
        Ok(listener) => Some(listener),
        Err(e) => {
            failures.push(format!("Could not listen for {name}: {e}"));
            None
        }
    }
}
