//! The agent as one process: every part built in dependency order, wired to the others, and shut
//! down in an order that settles outstanding work before the hardware is released.
//!
//! The agent starts knowing nothing but its own identity. There is no configuration file: the
//! device set arrives from the server over the link, so the process comes up with no printers and
//! acquires them when the first `config.sync` lands. Starting an agent that has never been paired
//! is therefore normal, not an error. It idles with an empty device set until someone pairs it,
//! which is the only behavior that makes sense in a container that would otherwise restart-loop
//! with the reason buried in the logs.
//!
//! Shutdown runs from one place rather than from individual components, so it happens once and
//! in a defined order, whether a signal or an operator asked for it.

use std::any::Any;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak};
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::console::manager::ConsoleManager;
use crate::device::registry::DeviceRegistry;
use crate::diagnostics;
use crate::link::FrameSender;
use crate::link::agent_info::AgentInfo;
use crate::link::agent_log::AgentLog;
use crate::link::client::LinkClient;
use crate::link::dispatcher::{
    ApplyConfig, DispatcherDeps, LinkDispatcher, dropped_devices_message,
};
use crate::link::frames::{AgentConfig, AgentFrame, DeviceConfig, JobsConfig};
use crate::logging;
use crate::pair::client::PairingClient;
use crate::pair::environment::{self, CODE_VARIABLE};
use crate::pair::service::PairingService;
use crate::print::service::{PortLookup, PrintService};
use crate::print::settings::{AgentSettings, JobSettings};
use crate::serial::manager::DeviceConnectionManager;
use crate::serial::system::PortProvider;
use crate::store::{IdentityStore, StoreError};

/// Where the identity lives, relative to the working directory.
const DATA_DIR: &str = "data";

/// Where the daily log files go, relative to the working directory.
const LOGS_DIR: &str = "logs";

/// Frames the link may hand over before the dispatcher has taken the previous one.
///
/// One, because the dispatcher acts on frames strictly one at a time anyway. The link keeps
/// reading the socket and holds what the dispatcher has not taken yet, so a small channel costs
/// nothing in responsiveness.
const FRAME_CHANNEL: usize = 1;

/// The shortest interval a sweep runs at. A zero interval would spin, and the server sends whole
/// seconds.
const MIN_SWEEP_INTERVAL: Duration = Duration::from_secs(1);

/// Reads an environment variable, `None` when it is unset.
pub type Environment = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// What the agent is started with.
pub struct AgentOptions {
    /// The working directory. `data/` and `logs/` are created inside it.
    pub work_dir: PathBuf,
    /// Lists and opens this machine's serial ports.
    pub provider: Arc<dyn PortProvider>,
    /// Pairing, the debug switch and the host name are read from here.
    pub env: Environment,
    /// Failures found before logging could start. Each is logged as an error once it has.
    pub startup_errors: Vec<String>,
}

/// Why the agent refused to start.
#[derive(Debug)]
pub enum StartError {
    /// The data directory or the identity in it could not be opened. Without it the agent cannot
    /// know who it is paired to, and pairing again would not survive a restart, so starting
    /// anyway would only look like it worked.
    Store(StoreError),
    /// [`Agent::start`] was awaited outside a tokio runtime.
    NoRuntime,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::Store(e) => write!(f, "Local store is unusable, refusing to start: {e}"),
            StartError::NoRuntime => {
                f.write_str("The agent must be started inside its async runtime")
            }
        }
    }
}

impl std::error::Error for StartError {}

/// What applying a configuration and shutting down both need to see and change, under one lock
/// so that neither can run in the middle of the other.
struct Lifecycle {
    shutting_down: bool,
    /// Follows the server's setting once a `config.sync` arrives, the built-in value until then.
    shutdown_grace: Duration,
}

/// The two recurring sweeps.
#[derive(Default)]
struct Janitor {
    status: Option<JoinHandle<()>>,
    eviction: Option<JoinHandle<()>>,
}

impl Janitor {
    fn stop(&mut self) {
        if let Some(task) = self.status.take() {
            task.abort();
        }
        if let Some(task) = self.eviction.take() {
            task.abort();
        }
    }
}

/// Marks shutdown as finished when dropped, which also happens if a shutdown step panics, so
/// nothing waiting on the agent is left waiting for good.
struct MarkStopped<'a>(&'a watch::Sender<bool>);

impl Drop for MarkStopped<'_> {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

/// The link, once it exists.
///
/// The serial layer is built before the link, because the link's dispatcher needs the serial
/// layer. Its reporter still has to reach the server, so it reports through this, which drops
/// lines until the link is put in and forwards them from then on.
#[derive(Default)]
struct LinkSlot(RwLock<Option<Arc<dyn FrameSender>>>);

impl LinkSlot {
    fn set(&self, sender: Arc<dyn FrameSender>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Some(sender);
    }
}

impl FrameSender for LinkSlot {
    fn send(&self, frame: AgentFrame) -> bool {
        let sender = self
            .0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        sender.is_some_and(|sender| sender.send(frame))
    }
}

/// The running agent.
pub struct Agent {
    /// This agent, for work it hands to its own runtime.
    me: Weak<Agent>,
    info: AgentInfo,
    started_at: DateTime<Utc>,
    debug: bool,
    runtime: Handle,
    /// This machine's serial ports, as `scan` lists them.
    provider: Arc<dyn PortProvider>,
    /// The operator console, while one is reading the terminal.
    console: Mutex<Option<ConsoleManager>>,
    registry: Arc<DeviceRegistry>,
    connections: Arc<DeviceConnectionManager>,
    printing: Arc<PrintService>,
    pairing: Arc<PairingService>,
    dispatcher: Arc<LinkDispatcher>,
    link: Arc<LinkClient>,
    /// The task that hands each frame from the link to the dispatcher.
    handler: Mutex<Option<JoinHandle<()>>>,
    janitor: Mutex<Janitor>,
    lifecycle: Mutex<Lifecycle>,
    /// Becomes true once shutdown has finished.
    stopped: watch::Sender<bool>,
}

impl Agent {
    /// Builds and starts every part, pairs from the environment if there is no identity yet, and
    /// connects if there is one.
    ///
    /// Must be awaited inside the agent's multi-thread tokio runtime. Returns once startup has
    /// settled, which includes the pairing attempt, so an operator watching a container's log sees
    /// its outcome straight after the startup lines. The agent then runs until
    /// [`shutdown`](Self::shutdown).
    pub async fn start(options: AgentOptions) -> Result<Arc<Agent>, StartError> {
        let AgentOptions {
            work_dir,
            provider,
            env,
            startup_errors,
        } = options;
        let runtime = Handle::try_current().map_err(|_| StartError::NoRuntime)?;
        let debug = diagnostics::debug_enabled(env(diagnostics::VARIABLE).as_deref());

        let logs = work_dir.join(LOGS_DIR);
        let log_failure = logging::init(&logs, debug).err();
        print_banner();
        if let Some(e) = log_failure {
            // The console still works, and an agent that refuses to print because its log
            // directory is read-only would be a worse outcome than one that logs less.
            logging::warn(&format!(
                "Could not open the log directory {}, so this run logs to the console only: {e}",
                logs.display()
            ));
        }
        for failure in &startup_errors {
            logging::error(failure);
        }

        let store = match IdentityStore::open(&work_dir.join(DATA_DIR)) {
            Ok(store) => Arc::new(store),
            Err(e) => {
                logging::error(&format!(
                    "Local store is unusable, refusing to start: {}",
                    diagnostics::describe(&e, debug)
                ));
                return Err(StartError::Store(e));
            }
        };

        let started_at = Utc::now();
        let info = AgentInfo::detect_with(&*env);
        let registry = Arc::new(DeviceRegistry::new());
        let link_slot = Arc::new(LinkSlot::default());
        let remote_log = AgentLog::new(link_slot.clone());
        let connections = Arc::new(DeviceConnectionManager::new(
            provider.clone(),
            remote_log.reporter(),
        ));
        let lookup: PortLookup = {
            let connections = connections.clone();
            Arc::new(move |name: &str| connections.port(name))
        };
        let printing = Arc::new(PrintService::new(
            JobSettings::DEFAULTS,
            lookup,
            Arc::new(Utc::now),
        ));
        printing.start();

        let pairing = Arc::new(PairingService::with_info(
            store.clone(),
            PairingClient::new(),
            info.clone(),
        ));

        let (frames, inbox) = mpsc::channel(FRAME_CHANNEL);
        let agent = Arc::new_cyclic(|me: &Weak<Agent>| {
            let apply_config: ApplyConfig = {
                let me = me.clone();
                Arc::new(
                    move |wire: Vec<DeviceConfig>,
                          jobs: Option<JobsConfig>,
                          timing: Option<AgentConfig>| {
                        if let Some(agent) = me.upgrade() {
                            agent.apply_config(
                                wire,
                                jobs.map_or(JobSettings::DEFAULTS, JobsConfig::settings),
                                timing.map_or(AgentSettings::DEFAULTS, AgentConfig::settings),
                            );
                        }
                    },
                )
            };
            let dispatcher = Arc::new(LinkDispatcher::new(DispatcherDeps {
                registry: registry.clone(),
                printing: printing.clone(),
                connections: connections.clone(),
                ports: provider.clone(),
                log: remote_log,
                apply_config,
            }));
            let link = LinkClient::new(store, info.clone(), frames);
            let (stopped, _) = watch::channel(false);
            Agent {
                me: me.clone(),
                info,
                started_at,
                debug,
                runtime: runtime.clone(),
                provider,
                console: Mutex::new(None),
                registry,
                connections,
                printing,
                pairing,
                dispatcher,
                link,
                handler: Mutex::new(None),
                janitor: Mutex::new(Janitor::default()),
                lifecycle: Mutex::new(Lifecycle {
                    shutting_down: false,
                    shutdown_grace: JobSettings::DEFAULTS.shutdown_grace,
                }),
                stopped,
            }
        });

        agent.wire(&link_slot);
        *lock(&agent.handler) = Some(runtime.spawn(agent.dispatcher.clone().run(inbox)));
        agent.schedule_sweeps(AgentSettings::DEFAULTS);

        // Pairing before anything interactive starts, so an operator watching a container's logs
        // sees the outcome rather than a prompt they cannot type at.
        if environment::resolve(&*env, &agent.pairing).await.is_some() {
            agent.link.start();
        }
        Ok(agent)
    }

    /// Connects the parts that refer to each other, now that all of them exist.
    ///
    /// Callbacks hold the other side weakly where a strong reference would make a cycle, so a
    /// dropped agent is freed rather than kept alive by its own wiring.
    fn wire(self: &Arc<Self>, link_slot: &LinkSlot) {
        link_slot.set(self.link.clone());
        self.dispatcher.attach(self.link.clone());

        let me = Arc::downgrade(self);
        let runtime = self.runtime.clone();
        self.link.on_unpaired(Box::new(move || {
            // Forgetting the device set closes ports and drains queues, which blocks, and this
            // runs on the link's own task.
            if let Some(agent) = me.upgrade() {
                runtime.spawn_blocking(move || agent.forget_pairing());
            }
        }));

        let dispatcher = Arc::downgrade(&self.dispatcher);
        self.link.outstanding_jobs(Box::new(move || {
            dispatcher
                .upgrade()
                .and_then(|dispatcher| dispatcher.outstanding_job_ids())
        }));

        let link = Arc::downgrade(&self.link);
        self.dispatcher.on_welcome_refused(Box::new(move || {
            if let Some(link) = link.upgrade() {
                link.stop("protocol version mismatch");
            }
        }));

        // An idle printer that is unplugged changes state on the presence checker's thread,
        // which nothing else watches, so it reports the change itself.
        let dispatcher = Arc::downgrade(&self.dispatcher);
        self.connections.on_change(Arc::new(move || {
            if let Some(dispatcher) = dispatcher.upgrade() {
                dispatcher.report_status();
            }
        }));
    }

    /// Adopts a device set, the job settings and the agent's own timing settings the server
    /// pushed.
    ///
    /// The single entry point for every device set replacement, so the layers that care are
    /// always updated together and in the right order: the serial layer first, because a print
    /// queue is built around the port that layer owns, then the job settings, which change what
    /// the print service does with the queues rather than which queues exist, and the agent's own
    /// timing last, because it governs schedules that depend on neither.
    ///
    /// The status and eviction sweeps are cancelled and started again at their new interval
    /// rather than left to pick it up on their next run, so a value tightened to catch a problem
    /// takes effect at once.
    ///
    /// This is also the one place where the device set actually changes, so it is where a name
    /// that drops out is reported to the dispatcher, whichever caller replaced the set.
    ///
    /// Blocks while ports open and queues drain. Does nothing once shutdown has begun.
    pub fn apply_config(&self, wire: Vec<DeviceConfig>, jobs: JobSettings, timing: AgentSettings) {
        let mut lifecycle = lock(&self.lifecycle);
        if lifecycle.shutting_down {
            return;
        }
        let before = self.registry.names();
        let dropped = self.registry.apply(wire);
        if let Some(message) = dropped_devices_message(&dropped) {
            logging::warn(&message);
        }
        let after = self.registry.names();
        for name in before.iter().filter(|name| !after.contains(name)) {
            self.dispatcher.forget_device(name);
        }
        let devices = self.registry.all();
        self.connections.apply_devices(&devices);
        self.printing.apply_devices(&devices);
        self.printing.settings(jobs);
        lifecycle.shutdown_grace = jobs.shutdown_grace;

        self.schedule_sweeps(timing);

        logging::info(&format!(
            "Configuration applied: {} device(s)",
            self.registry.size()
        ));
    }

    /// Forgets the credential and the device set after the server unpaired this agent.
    ///
    /// The printers belonged to the server this agent has just been cut off from, and a
    /// credential the server no longer knows would only stop the next boot from pairing again
    /// with the fresh code an operator has put in place.
    pub fn forget_pairing(&self) {
        if let Err(e) = self.pairing.unpair() {
            logging::error(&format!(
                "Could not clear the stored credential after the server unpaired this agent: {}",
                diagnostics::describe(&e, self.debug)
            ));
        }
        self.apply_config(Vec::new(), JobSettings::DEFAULTS, AgentSettings::DEFAULTS);
        logging::warn(&format!(
            "To pair again, generate a new code in the panel under Agents, then either set {CODE_VARIABLE} and restart, or run 'pair <server-url> <code>' on this console."
        ));
    }

    /// Stops the agent in dependency order. Only the first call does the work. Later calls wait
    /// for it to finish.
    ///
    /// Queues settle what is outstanding first, while the link is still up. Queued work is
    /// cancelled, and a job mid-write gets the shutdown grace to finish before it is failed. The
    /// server has no other source for these outcomes. Then the link stops, and every job update
    /// it accepted before that goes out ahead of its close frame, within the link's close timeout.
    /// An update the link refused because it was already down is settled by the server on the
    /// next handshake. Then the serial ports are released, and the log is flushed last so the final
    /// lines reach the disk.
    ///
    /// The work runs as a task of its own, so it finishes even if the caller stops waiting.
    pub async fn shutdown(self: &Arc<Self>) {
        let agent = self.clone();
        // Detached on purpose. Completion is observed through `wait`, which the task signals
        // even if one of its steps panics.
        drop(
            self.runtime
                .spawn(async move { agent.stop_in_order().await }),
        );
        self.wait().await;
    }

    async fn stop_in_order(self: Arc<Self>) {
        let agent = self.clone();
        let first = tokio::task::spawn_blocking(move || agent.begin_shutdown())
            .await
            .unwrap_or(false);
        if !first {
            return;
        }
        let _signal_when_done = MarkStopped(&self.stopped);
        logging::info("Shutting down...");

        self.stop_console();
        lock(&self.janitor).stop();

        let printing = self.printing.clone();
        let grace = lock(&self.lifecycle).shutdown_grace;
        blocking("Stopping the print queues", move || {
            printing.shutdown(grace)
        })
        .await;

        self.link.shutdown().await;
        let handler = lock(&self.handler).take();
        if let Some(handler) = handler {
            handler.abort();
        }

        let connections = self.connections.clone();
        blocking("Closing the printer ports", move || connections.shutdown()).await;

        // A prompt may still be waiting with the terminal in raw mode, and it never returns now,
        // so the terminal is handed back as the console found it. Log lines then go straight to
        // the terminal, since nothing redraws the prompt around them any more.
        if let Some(console) = lock(&self.console).take() {
            logging::clear_console_sink();
            console.restore_terminal();
        }

        logging::info("Goodbye");
        logging::flush();
    }

    /// Marks shutdown as begun. Returns false when it already was.
    ///
    /// Takes the lifecycle lock, so it waits for a configuration being applied to finish, and no
    /// configuration is applied after it.
    fn begin_shutdown(&self) -> bool {
        let mut lifecycle = lock(&self.lifecycle);
        !std::mem::replace(&mut lifecycle.shutting_down, true)
    }

    /// Starts [`shutdown`](Self::shutdown) on the agent's runtime and returns at once, for a
    /// caller that is not async, such as the console's `stop`. [`wait`](Self::wait) resolves when
    /// it has finished.
    pub fn request_shutdown(&self) {
        if let Some(agent) = self.me.upgrade() {
            drop(self.runtime.spawn(async move { agent.shutdown().await }));
        }
    }

    /// Starts the operator console, if stdin and stdout are both a terminal. Returns whether it
    /// started.
    ///
    /// Called by the process once startup has settled, so the prompt appears after the startup
    /// log rather than in the middle of it. Never called by tests, which must not read the
    /// terminal they happen to run in.
    pub fn start_console(self: &Arc<Self>) -> bool {
        let Some(console) = ConsoleManager::start(self.clone()) else {
            return false;
        };
        *lock(&self.console) = Some(console);
        logging::info("Console ready; type 'help' for commands");
        true
    }

    /// Whether an operator console is reading the terminal.
    pub fn console_running(&self) -> bool {
        lock(&self.console)
            .as_ref()
            .is_some_and(ConsoleManager::is_running)
    }

    /// Stops the operator console, if one is running. It is kept until shutdown finishes, which
    /// puts the terminal settings back.
    pub fn stop_console(&self) {
        if let Some(console) = lock(&self.console).as_ref() {
            console.stop();
        }
    }

    /// Resolves once shutdown has finished.
    pub async fn wait(&self) {
        let mut stopped = self.stopped.subscribe();
        let _ = stopped.wait_for(|stopped| *stopped).await;
    }

    /// Starts the status report and job eviction sweeps at the given intervals, replacing any
    /// running ones.
    fn schedule_sweeps(&self, timing: AgentSettings) {
        let mut janitor = lock(&self.janitor);
        janitor.stop();

        // A backstop, not the main channel: every state change reports itself at once. This
        // catches the ones nothing observes, chiefly a background reconnect finding its printer
        // again, which would otherwise show as offline in the panel until someone touched it.
        let dispatcher = Arc::downgrade(&self.dispatcher);
        janitor.status = Some(self.runtime.spawn(sweep(
            timing.status_interval,
            "Status report failed",
            move || {
                if let Some(dispatcher) = dispatcher.upgrade() {
                    dispatcher.report_status();
                }
            },
        )));

        let printing = Arc::downgrade(&self.printing);
        janitor.eviction = Some(self.runtime.spawn(sweep(
            timing.eviction_interval,
            "Job eviction failed",
            move || {
                if let Some(printing) = printing.upgrade() {
                    printing.evict_expired_jobs();
                }
            },
        )));
    }

    /// The connection to the server.
    pub fn link(&self) -> &Arc<LinkClient> {
        &self.link
    }

    /// Job records and the per-device queues.
    pub fn print_service(&self) -> &Arc<PrintService> {
        &self.printing
    }

    /// The printer handlers for the current device set.
    pub fn connections(&self) -> &Arc<DeviceConnectionManager> {
        &self.connections
    }

    /// The device set and synced images the server last pushed.
    pub fn registry(&self) -> &Arc<DeviceRegistry> {
        &self.registry
    }

    /// Pairing and the stored identity.
    pub fn pairing(&self) -> &Arc<PairingService> {
        &self.pairing
    }

    /// How this agent describes itself to the server.
    pub fn info(&self) -> &AgentInfo {
        &self.info
    }

    /// When this agent finished opening its store.
    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    /// This machine's serial ports.
    pub fn ports(&self) -> &Arc<dyn PortProvider> {
        &self.provider
    }

    /// The runtime the agent's async work runs on.
    pub fn runtime(&self) -> &Handle {
        &self.runtime
    }
}

/// Written by hand so nothing about the credential can reach a log line.
impl fmt::Debug for Agent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Agent")
            .field("link", &self.link.state())
            .field("devices", &self.registry.size())
            .field("started_at", &self.started_at)
            .finish_non_exhaustive()
    }
}

/// Runs `tick` every `period`, first after one period has passed.
///
/// Each run happens on a blocking thread, so a slow one cannot hold up the runtime. A run that
/// panics is logged and the sweep carries on, because a sweep that died would silently stop every
/// future run.
async fn sweep(period: Duration, failure: &'static str, tick: impl Fn() + Send + Sync + 'static) {
    let period = period.max(MIN_SWEEP_INTERVAL);
    let tick = Arc::new(tick);
    let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    loop {
        interval.tick().await;
        let tick = tick.clone();
        if let Err(e) = tokio::task::spawn_blocking(move || tick()).await
            && e.is_panic()
        {
            logging::error(&format!(
                "{failure}: {}",
                panic_message(e.into_panic().as_ref())
            ));
        }
    }
}

/// Runs one blocking shutdown step off the runtime's threads. A step that panics is logged and
/// shutdown carries on with the next, so one broken part cannot keep the rest open.
async fn blocking(step: &'static str, work: impl FnOnce() + Send + 'static) {
    if let Err(e) = tokio::task::spawn_blocking(work).await {
        let reason = if e.is_panic() {
            panic_message(e.into_panic().as_ref())
        } else {
            e.to_string()
        };
        logging::error(&format!("{step} failed: {reason}"));
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "a panic with no message".to_string()
    }
}

fn print_banner() {
    const MAGENTA: &str = "\x1b[35m";
    const RESET: &str = "\x1b[0m";
    let lines = [
        r" _____             ____    ___   ____  ".to_string(),
        r"|  ___|___  _ __  |  _ \  / _ \ / ___| ".to_string(),
        r"| |_  / _ \| '_ \ | |_) || | | |\___ \ ".to_string(),
        r"|  _||  __/| | | ||  __/ | |_| | ___) |".to_string(),
        r"|_|   \___||_| |_||_|     \___/ |____/ ".to_string(),
        format!("• Version: {}", crate::VERSION),
        "• Author: NATroutter".to_string(),
        "• Website: https://NATroutter.fi".to_string(),
    ];
    for line in lines {
        println!("{MAGENTA}{line}{RESET}");
    }
    println!(" ");
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
