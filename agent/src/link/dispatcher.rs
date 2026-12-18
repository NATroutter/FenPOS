//! Acts on what the server sends, and reports back what happened.
//!
//! **The agent does not trust the server.** That sounds backwards until you consider what a
//! compromised server could otherwise do: it holds every agent's credential path and speaks to
//! hardware in premises it has never seen. So every dispatch is re-checked against this agent's
//! own device set and its own queue depth, a job it cannot render is refused rather than partially
//! printed, and a repeated job identifier prints nothing. None of these checks assume the server
//! did its own.
//!
//! Frames are acted on strictly in arrival order, one at a time. Each is handled on a blocking
//! thread and awaited before the next is taken, because handling is not cheap: a raw write waits
//! on a serial port for as long as its write timeout, up to two minutes, and a configuration
//! snapshot opens ports and drains queues for as many as 256 devices. The link keeps reading the
//! socket and answering pings meanwhile, so a slow frame never costs the connection.

use std::any::Any;
use std::collections::HashSet;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak};

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use chrono::{SecondsFormat, Utc};
use tokio::sync::mpsc;

use super::agent_log::AgentLog;
use super::codec::MAX_REPORTED_OUTSTANDING;
use super::frames::{
    AgentConfig, AgentFrame, CommandResult, ConfigSync, DeviceCommandKind, DeviceConfig,
    DeviceStatus, JobUpdate, JobsConfig, PROTOCOL_VERSION, PortsResult, SerialPort, ServerFrame,
    StatusReport, Welcome, WireJob,
};
use super::raw_limit::RawWriteLimit;
use super::{FrameSender, NoLink, ProtocolError, ir};
use crate::device::registry::DeviceRegistry;
use crate::device::settings::Device;
use crate::enums::{Connection, JobState};
use crate::logging;
use crate::print::CompiledJob;
use crate::print::job::{JobListener, PrintJob};
use crate::print::service::{AcceptError, PrintService, SubmitError};
use crate::print::{compiler, images, test_page};
use crate::serial::manager::DeviceConnectionManager;
use crate::serial::port::PrinterPort;
use crate::serial::system::PortProvider;
use crate::util::text::safe;
use crate::util::utf16;

/// Reported when a dispatch names a device this agent does not have.
const UNKNOWN_DEVICE: &str = "unknown_device";

/// Reported when a dispatch carries something this agent cannot render.
const UNRENDERABLE: &str = "invalid_job";

/// Reported for any job this agent accepted and then could not print.
///
/// One code rather than several because the distinctions that matter (the queue was full, the
/// port was closed, the write timed out) are already in the message, and a code the server does
/// not branch on is only useful for grouping.
const PRINT_FAILED: &str = "print_failed";

/// The reason given for a job whose render failed in a way nobody planned for. Deliberately
/// generic: an internal failure's own text is not written for whoever wrote the markup, and the
/// detail that explains it belongs in this agent's log rather than in a job row on a screen.
const RENDER_CRASHED: &str = "This agent could not render that job.";

/// Bounds from the server's serial port schema. A frame breaking one is refused whole, so a
/// single long descriptor would empty the panel's port picker.
const MAX_PORT_NAME_UNITS: usize = 256;
const MAX_PORT_DESCRIPTION_UNITS: usize = 256;
const MAX_PORT_SERIAL_UNITS: usize = 128;

/// Ports reported in one answer, also from the server's schema.
const MAX_PORTS_REPORTED: usize = 256;

/// Decodes a raw write's payload: the standard alphabet, padding optional, and bits left over
/// in the last character ignored rather than refused.
const RAW_PAYLOAD: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// Adopts a device set, the job settings and the agent's own timing settings the server pushed,
/// together.
///
/// One callback taking all three rather than separate ones, because they arrive in the same
/// `config.sync` frame and must be applied as a single update: the job and agent settings only
/// make sense read alongside the devices they now govern. `None` settings mean the server sent
/// none, and the defaults apply.
///
/// It is also what unpairing calls with an empty device set, so anything that must happen on
/// every replacement belongs in it, including telling [`LinkDispatcher::forget_device`] which
/// names dropped out. It blocks while ports open and queues drain, and runs on a blocking thread.
pub type ApplyConfig =
    Arc<dyn Fn(Vec<DeviceConfig>, Option<JobsConfig>, Option<AgentConfig>) + Send + Sync>;

/// Everything the dispatcher acts on.
pub struct DispatcherDeps {
    /// This agent's device set and synced images, consulted for every dispatch.
    pub registry: Arc<DeviceRegistry>,
    /// Where accepted jobs are queued.
    pub printing: Arc<PrintService>,
    /// The serial layer, for opening and closing ports and for raw writes.
    pub connections: Arc<DeviceConnectionManager>,
    /// Lists this machine's serial ports for a scan.
    pub ports: Arc<dyn PortProvider>,
    /// Where activity is reported before a link is attached.
    pub log: AgentLog,
    /// Adopts what a `config.sync` carries.
    pub apply_config: ApplyConfig,
}

type Handler = Arc<dyn Fn() + Send + Sync>;

/// Acts on server frames and reports back over the attached link.
pub struct LinkDispatcher {
    shared: Arc<Shared>,
}

struct Shared {
    registry: Arc<DeviceRegistry>,
    printing: Arc<PrintService>,
    connections: Arc<DeviceConnectionManager>,
    ports: Arc<dyn PortProvider>,
    apply_config: ApplyConfig,
    /// Jobs this agent accepted from the server and has not yet finished.
    ///
    /// Only these are reported. A job printed from the console has an identifier the server never
    /// issued, and reporting it would make the server log a warning for a job it has no record
    /// of. Entries are removed when the job reaches a final state, so the set stays the size of
    /// the work actually outstanding.
    dispatched: Mutex<HashSet<String>>,
    raw_writes: RawWriteLimit,
    sender: RwLock<Arc<dyn FrameSender>>,
    /// Writes locally and forwards to the panel. Local only until a link is attached, because a
    /// refusal before then still belongs in this agent's log.
    log: RwLock<AgentLog>,
    welcome_refused: RwLock<Option<Handler>>,
}

/// A device command, unpacked from its frame.
struct Command {
    kind: DeviceCommandKind,
    request_id: String,
    device: String,
    job_id: Option<String>,
}

/// How a render attempt ended.
enum Rendered {
    Ok(CompiledJob),
    /// The renderer refused the job, in words written for whoever composed it.
    Refused(String),
    /// The renderer failed in a way nobody planned for. The text is for the local log only.
    Crashed(String),
}

impl LinkDispatcher {
    pub fn new(deps: DispatcherDeps) -> LinkDispatcher {
        LinkDispatcher {
            shared: Arc::new(Shared {
                registry: deps.registry,
                printing: deps.printing,
                connections: deps.connections,
                ports: deps.ports,
                apply_config: deps.apply_config,
                dispatched: Mutex::new(HashSet::new()),
                raw_writes: RawWriteLimit::new(Arc::new(Utc::now)),
                sender: RwLock::new(Arc::new(NoLink)),
                log: RwLock::new(deps.log),
                welcome_refused: RwLock::new(None),
            }),
        }
    }

    /// Supplies the link to report on, and starts reporting job state changes over it.
    ///
    /// Separate from construction because the two refer to each other: the link hands frames
    /// here, and this needs the link to answer them. Set once, right after both exist.
    pub fn attach(&self, sender: Arc<dyn FrameSender>) {
        *write(&self.shared.log) = AgentLog::new(sender.clone());
        *write(&self.shared.sender) = sender;
        self.shared
            .printing
            .jobs()
            .listener(reporter(Arc::downgrade(&self.shared)));
    }

    /// Registers what to do when the server speaks a protocol this agent does not.
    ///
    /// Stopping the link is the caller's decision, not this type's: it holds no socket. Runs once
    /// per refused welcome.
    pub fn on_welcome_refused(&self, handler: Box<dyn Fn() + Send + Sync>) {
        *write(&self.shared.welcome_refused) = Some(Arc::from(handler));
    }

    /// Acts on one frame and returns once it has been acted on.
    ///
    /// The work runs on a blocking thread, so a caller awaiting each frame in turn keeps them
    /// strictly ordered without holding up the runtime. A panic while handling is a bug in this
    /// agent: it is logged, and the next frame is handled as usual. Must be awaited inside the
    /// agent's async runtime.
    pub async fn handle(&self, frame: ServerFrame) {
        let kind = frame.type_name();
        let shared = self.shared.clone();
        if let Err(failure) = tokio::task::spawn_blocking(move || shared.handle(frame)).await {
            let reason = if failure.is_panic() {
                panic_message(failure.into_panic().as_ref())
            } else {
                failure.to_string()
            };
            logging::error(&format!("Failed to handle a {kind} frame: {reason}"));
        }
    }

    /// The handler task: acts on every frame the link delivers, one at a time, until the link
    /// lets go of the channel.
    pub async fn run(self: Arc<Self>, mut frames: mpsc::Receiver<ServerFrame>) {
        while let Some(frame) = frames.recv().await {
            self.handle(frame).await;
        }
    }

    /// The jobs this agent accepted and has not finished reporting on.
    ///
    /// Sent with each `hello` so the server can settle the ones this agent no longer has. It
    /// cannot work that out alone: a job's outcome only reaches it in an update, an update that
    /// could not be sent is dropped rather than queued, and a restart empties this set entirely.
    ///
    /// `None` when there are too many to report honestly. A truncated list would claim the
    /// missing jobs are finished.
    pub fn outstanding_job_ids(&self) -> Option<Vec<String>> {
        let ids: Vec<String> = lock(&self.shared.dispatched).iter().cloned().collect();
        (ids.len() <= MAX_REPORTED_OUTSTANDING).then_some(ids)
    }

    /// Drops the raw write budget held for a device that is no longer configured.
    ///
    /// The configuration callback calls this for each name that drops out of a device set
    /// replacement, whichever path replaced it: a `config.sync`, a local unpair or the server
    /// unpairing this agent. A name that stays configured is never touched, which is what stops a
    /// device from buying itself a fresh burst just by surviving an update.
    pub fn forget_device(&self, device: &str) {
        self.shared.raw_writes.forget(device);
    }

    /// Pushes the observed state of every device.
    ///
    /// Pushed rather than polled, and pushed after anything that could have changed it. The
    /// panel's picture of a printer is only ever as fresh as the last report, so a change that did
    /// not trigger one shows as a stale chip nobody can explain.
    pub fn report_status(&self) {
        self.shared.report_status();
    }
}

impl fmt::Debug for LinkDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkDispatcher")
            .field("outstanding", &lock(&self.shared.dispatched).len())
            .finish_non_exhaustive()
    }
}

/// Describes one serial port in the shape the server accepts.
///
/// Clamped rather than passed through. A USB device's descriptor strings are chosen by whoever
/// made it, so their length is not this agent's to assume, and they are escaped like any other
/// text this agent did not choose. A port that is not USB reports no ids, and the schema wants
/// 0 for that rather than anything negative.
pub fn describe_port(
    name: &str,
    description: &str,
    vendor_id: i32,
    product_id: i32,
    serial_number: &str,
    connection: Connection,
) -> SerialPort {
    SerialPort {
        name: clamp(&safe(name), MAX_PORT_NAME_UNITS),
        description: clamp(&safe(description), MAX_PORT_DESCRIPTION_UNITS),
        vendor_id: vendor_id.max(0),
        product_id: product_id.max(0),
        serial_number: clamp(&safe(serial_number), MAX_PORT_SERIAL_UNITS),
        connection,
    }
}

/// The warning for device names a device set replacement dropped, or `None` when it dropped
/// none.
///
/// The registry drops a name the server sent more than once, keeping the last usable entry, and
/// a device whose settings cannot describe a working printer. It reports both in one list, so
/// the wording covers either reason.
pub fn dropped_devices_message(dropped: &[String]) -> Option<String> {
    if dropped.is_empty() {
        return None;
    }
    Some(format!(
        "The server sent more than one device called {}, or settings for one that no printer can use. Only the last usable entry for each name is configured.",
        dropped.join(", ")
    ))
}

impl Shared {
    fn handle(&self, frame: ServerFrame) {
        match frame {
            ServerFrame::Welcome(welcome) => self.on_welcome(&welcome),
            ServerFrame::ConfigSync(sync) => self.on_config_sync(sync),
            ServerFrame::JobDispatch(job) => self.on_dispatch(&job),
            ServerFrame::JobCancel { job_id } => self.on_cancel(&job_id),
            ServerFrame::PortsScan { request_id } => self.on_ports_scan(request_id),
            ServerFrame::DeviceCommand {
                kind,
                request_id,
                device,
                job_id,
            } => self.on_command(&Command {
                kind,
                request_id,
                device,
                job_id,
            }),
            ServerFrame::RawWrite {
                request_id,
                device,
                bytes,
            } => self.on_raw_write(&request_id, &device, &bytes),
        }
    }

    fn on_welcome(&self, welcome: &Welcome) {
        if i64::from(welcome.protocol_version) != i64::from(PROTOCOL_VERSION) {
            // Stopped rather than logged. A newer server's next dispatch may carry a directive
            // this agent refuses, and failing receipt by receipt is a worse way to find that out
            // than one refusal at the handshake, which is what the version exists to produce.
            logging::error(&format!(
                "This server speaks link protocol {}; this agent speaks {PROTOCOL_VERSION}. Update the agent. The link will not reconnect until it is restarted against a server it can speak to.",
                welcome.protocol_version
            ));
            let handler = read(&self.welcome_refused).clone();
            if let Some(handler) = handler {
                handler();
            }
            return;
        }
        logging::info(&format!(
            "Server welcomed this agent as '{}'",
            safe(&welcome.agent_name)
        ));
    }

    /// Adopts a configuration snapshot.
    ///
    /// The images are taken first, so a device about to start printing cannot be handed a job
    /// for a raster the registry has not adopted yet. They go straight to the registry rather
    /// than through the callback, because nothing else has to react to them: adopting devices
    /// reopens ports and rebuilds queues, while adopting images is a swap.
    fn on_config_sync(&self, sync: ConfigSync) {
        self.registry.apply_rasters(sync.assets);
        (self.apply_config)(sync.devices, sync.jobs, sync.agent);
        self.report_status();
    }

    /// Prints a job the server dispatched, or reports why it could not.
    ///
    /// Every refusal is reported. A job that is silently dropped leaves the panel showing QUEUED
    /// forever, which looks like a slow printer rather than a job that will never print.
    fn on_dispatch(&self, job: &WireJob) {
        let Some(device) = self.registry.device(&job.device) else {
            self.log().warn(
                None,
                &format!(
                    "Refused job {}: no device named '{}'",
                    job.job_id, job.device
                ),
            );
            self.report(
                &job.job_id,
                JobState::Failed,
                None,
                None,
                Some(UNKNOWN_DEVICE),
                Some(format!("This agent has no device named '{}'", job.device)),
            );
            return;
        };
        let rendered = render_guarded(|| ir::render(job, &device, &self.registry));
        self.accept_rendered(job, &device, rendered);
    }

    fn accept_rendered(&self, job: &WireJob, device: &Device, rendered: Rendered) {
        let id = job.job_id.as_str();
        let compiled = match rendered {
            Rendered::Ok(compiled) => compiled,
            Rendered::Refused(reason) => {
                self.log()
                    .warn(Some(&job.device), &format!("Refused job {id}: {reason}"));
                self.report(
                    id,
                    JobState::Failed,
                    None,
                    None,
                    Some(UNRENDERABLE),
                    Some(reason),
                );
                return;
            }
            Rendered::Crashed(detail) => {
                logging::error(&format!(
                    "Could not render job {id} for device '{}': {detail}",
                    job.device
                ));
                self.log().error(
                    Some(&job.device),
                    &format!("Job {id} failed while being rendered; see the agent log"),
                );
                self.report(
                    id,
                    JobState::Failed,
                    None,
                    None,
                    Some(UNRENDERABLE),
                    Some(RENDER_CRASHED.to_string()),
                );
                return;
            }
        };
        let lines = compiled.lines;
        let bytes = compiled.bytes();

        // Registered before submission, so a state change the queue fires the instant it accepts
        // the job is already recognised as reportable.
        lock(&self.dispatched).insert(id.to_string());

        match self.printing.accept(device, id, compiled) {
            Ok(Some(_)) => self.log().info(
                Some(&device.name),
                &format!("Accepted job {id} ({lines} lines, {bytes} bytes)"),
            ),
            Ok(None) => {
                // Already seen. The server is retrying something this agent has, so there is
                // nothing to print and nothing to correct.
                self.release_if_finished(id);
                logging::info(&format!("Ignored a repeat dispatch of job {id}"));
            }
            Err(AcceptError::Rejected(rejected)) => {
                // The print service failed the job, which fired the listener, so the server has
                // already been told. Only the local log is left to write.
                self.log().warn(
                    Some(&device.name),
                    &format!("Job {id} refused: {}", rejected.message),
                );
            }
            Err(AcceptError::NoQueue(_)) => {
                // Known to the registry but without a queue, which means its port never opened.
                lock(&self.dispatched).remove(id);
                self.log().warn(
                    Some(&device.name),
                    &format!("Refused job {id}: {} has no queue", device.name),
                );
                self.report(
                    id,
                    JobState::Failed,
                    None,
                    None,
                    Some(UNKNOWN_DEVICE),
                    Some(unusable(&device.name)),
                );
            }
        }
    }

    /// Stops counting a repeated job as outstanding when the original has already finished.
    ///
    /// The repeat re-registered the identifier, and nothing would ever report on it again: the
    /// listener removed it when the original reached its final state. A job still waiting or
    /// printing keeps it, because its own final state removes it then.
    fn release_if_finished(&self, id: &str) {
        let finished = self
            .printing
            .jobs()
            .find(id)
            .is_none_or(|job| job.is_terminal());
        if finished {
            lock(&self.dispatched).remove(id);
        }
    }

    /// Withdraws a job the server asked to cancel.
    ///
    /// Silent towards the server when the job is unknown or has already started. Both are
    /// ordinary races rather than faults: the server sends this without knowing whether the paper
    /// has moved, and the job update the queue emits is the authoritative answer either way.
    fn on_cancel(&self, job_id: &str) {
        match self.printing.jobs().find(job_id) {
            Some(job) => {
                if job.cancel() {
                    logging::info(&format!("Cancelled job {job_id} on request"));
                } else {
                    logging::info(&format!(
                        "Job {job_id} could not be cancelled; it is {}",
                        job.state().wire()
                    ));
                }
            }
            None => logging::warn(&format!("Asked to cancel unknown job {job_id}")),
        }
    }

    /// Answers a request for this machine's serial ports.
    ///
    /// The panel's port picker is filled from this rather than from anything typed, because the
    /// operator configuring a printer is usually not at the machine it is plugged into, and a
    /// mistyped port name fails as a device that simply never connects.
    fn on_ports_scan(&self, request_id: String) {
        let mut ports = Vec::new();
        for port in self.ports.list() {
            if ports.len() == MAX_PORTS_REPORTED {
                logging::warn(&format!(
                    "This machine reports more than {MAX_PORTS_REPORTED} serial ports; the rest are not being reported"
                ));
                break;
            }
            ports.push(describe_port(
                &port.name,
                &port.description,
                port.vendor_id,
                port.product_id,
                port.serial_number.as_deref().unwrap_or(""),
                port.connection,
            ));
        }
        logging::info(&format!(
            "Reported {} serial port(s) to the server",
            ports.len()
        ));
        self.send(AgentFrame::PortsResult(PortsResult { request_id, ports }));
    }

    /// Acts on one printer.
    ///
    /// Every outcome is answered, including the failures. An operator who pressed Connect and got
    /// nothing back cannot tell a port that will not open from a link that dropped the request,
    /// and those need different actions from them.
    fn on_command(&self, command: &Command) {
        let name = command.device.as_str();
        let Some(device) = self.registry.device(name) else {
            self.answer(
                command,
                false,
                &format!("This agent has no device named '{name}'"),
            );
            return;
        };

        match command.kind {
            DeviceCommandKind::Connect => self.connect(command),
            DeviceCommandKind::Disconnect => self.disconnect(command),
            DeviceCommandKind::Pause => match self.printing.queue(name) {
                Ok(queue) => {
                    queue.pause();
                    self.answer(command, true, "Printing paused");
                }
                Err(_) => self.answer(command, false, &unusable(name)),
            },
            DeviceCommandKind::Resume => match self.printing.queue(name) {
                Ok(queue) => {
                    queue.resume();
                    self.answer(command, true, "Printing resumed");
                }
                Err(_) => self.answer(command, false, &unusable(name)),
            },
            DeviceCommandKind::ClearQueue => match self.printing.queue(name) {
                Ok(queue) => {
                    let cancelled = queue.clear();
                    self.answer(
                        command,
                        true,
                        &format!("Cancelled {cancelled} queued job(s)"),
                    );
                }
                Err(_) => self.answer(command, false, &unusable(name)),
            },
            DeviceCommandKind::Test => self.test(command, &device),
        }
        self.report_status();
    }

    fn connect(&self, command: &Command) {
        let name = command.device.as_str();
        let Some(handler) = self.connections.handler(name) else {
            self.answer(
                command,
                false,
                &format!("Device '{name}' has no serial handler"),
            );
            return;
        };

        handler.connect();
        let port = handler.settings().port.clone();
        if handler.status().is_usable() {
            self.answer(command, true, &format!("Connected to {port}"));
            return;
        }

        // The handler's status carries the diagnosis the operator needs (no such port, or in use
        // by another process), so it is reported rather than a generic failure.
        handler.start_reconnect_loop();
        self.answer(
            command,
            false,
            &format!("{} on {port}", handler.status().label()),
        );
    }

    fn disconnect(&self, command: &Command) {
        let name = command.device.as_str();
        let Some(handler) = self.connections.handler(name) else {
            self.answer(
                command,
                false,
                &format!("Device '{name}' has no serial handler"),
            );
            return;
        };
        handler.disconnect();
        self.answer(command, true, "Disconnected");
    }

    /// Prints a test page composed here rather than by the server.
    ///
    /// The page exists to prove what this printer does with the settings this agent holds.
    /// Compiling it from the server's copy would still pass if the two had diverged, which is
    /// exactly the fault someone reaches for a test page to find.
    ///
    /// Composed here, but recorded there: a command carrying a job id names the row the server
    /// created for this page, and the page is queued under that id exactly as a dispatched job
    /// is, so the same state reports reach the panel. A command with no id, from an older server,
    /// prints an unrecorded page.
    fn test(&self, command: &Command, device: &Device) {
        let images = images::for_device(device, &self.registry.synced());
        let body = test_page::body_for(device, &images);

        let Some(job_id) = command.job_id.as_deref() else {
            match self.printing.submit(device, &body, &images) {
                Ok(job) => self.answer(command, true, &format!("Queued test page {}", job.id())),
                Err(SubmitError::Request(error)) => self.answer(command, false, &error.message),
                Err(SubmitError::Rejected(rejected)) => {
                    self.answer(command, false, &rejected.message);
                }
                Err(SubmitError::NoQueue(_)) => {
                    self.answer(command, false, &unusable(&device.name));
                }
            }
            return;
        };

        let compiled = match compiler::compile(&body, device, &images) {
            Ok(compiled) => compiled,
            Err(error) => {
                // The page never became a job here, so nothing will report it. The row the server
                // holds must still be settled, or it sits QUEUED forever.
                lock(&self.dispatched).remove(job_id);
                self.report(
                    job_id,
                    JobState::Failed,
                    None,
                    None,
                    Some(UNRENDERABLE),
                    Some(error.message.clone()),
                );
                self.answer(command, false, &error.message);
                return;
            }
        };
        let lines = compiled.lines;
        let bytes = compiled.bytes();

        // Registered before submission, as for a dispatch: the queue can fire a state change the
        // instant it accepts the job, and that change must already count as reportable.
        lock(&self.dispatched).insert(job_id.to_string());
        match self.printing.accept(device, job_id, compiled) {
            Ok(Some(_)) => self.answer(
                command,
                true,
                &format!("Queued test page {job_id} ({lines} lines, {bytes} bytes)"),
            ),
            Ok(None) => {
                self.release_if_finished(job_id);
                self.answer(
                    command,
                    true,
                    &format!("Test page {job_id} was already queued"),
                );
            }
            // Failed by the print service through the listener, so the server has been told.
            // Only the command's answer is left.
            Err(AcceptError::Rejected(rejected)) => {
                self.answer(command, false, &rejected.message);
            }
            Err(AcceptError::NoQueue(_)) => {
                lock(&self.dispatched).remove(job_id);
                self.answer(command, false, &unusable(&device.name));
            }
        }
    }

    /// Writes bytes to a printer exactly as given.
    ///
    /// Every one is logged and forwarded, including the ones that succeed. This is the only frame
    /// that hands arbitrary bytes to hardware, so the agent keeps its own record of what it was
    /// asked to write, which is the last thing standing if the server is ever the problem.
    ///
    /// The write goes straight to the port rather than through the queue. That is the point of
    /// the tool: someone is debugging a printer that is not behaving, and making their bytes wait
    /// behind a stuck job would defeat the exercise.
    fn on_raw_write(&self, request_id: &str, device: &str, bytes: &str) {
        if self.registry.device(device).is_none() {
            self.reply(
                request_id,
                false,
                &format!("This agent has no device named '{device}'"),
                device,
            );
            return;
        }

        if !self.raw_writes.try_acquire(device) {
            self.reply(
                request_id,
                false,
                "Too many raw writes for this device; try again in a moment",
                device,
            );
            return;
        }

        let Ok(payload) = RAW_PAYLOAD.decode(bytes) else {
            self.reply(request_id, false, "Payload was not valid base64", device);
            return;
        };

        let Some(port) = self.connections.port(device) else {
            self.reply(request_id, false, "Device has no serial handler", device);
            return;
        };

        match port.write(&payload) {
            Ok(()) => {
                // Logged at warning level even on success. This is not an error, but it is the
                // one thing in the system worth noticing in a log nobody was reading closely.
                self.log().warn(
                    Some(device),
                    &format!("Raw write of {} bytes", payload.len()),
                );
                self.reply(
                    request_id,
                    true,
                    &format!("Wrote {} bytes", payload.len()),
                    device,
                );
            }
            Err(error) => self.reply(request_id, false, error.message(), device),
        }
        self.report_status();
    }

    /// Sends an answer for a request that is not a device command.
    fn reply(&self, request_id: &str, ok: bool, message: &str, device: &str) {
        if !ok {
            self.log().warn(Some(device), message);
        }
        self.send(AgentFrame::CommandResult(CommandResult {
            request_id: request_id.to_string(),
            ok,
            message: Some(message.to_string()),
        }));
    }

    /// Sends the answer to a command, and logs what it was.
    fn answer(&self, command: &Command, ok: bool, message: &str) {
        let kind = command.kind.wire();
        if ok {
            self.log()
                .info(Some(&command.device), &format!("{kind}: {message}"));
        } else {
            self.log()
                .warn(Some(&command.device), &format!("{kind} failed: {message}"));
        }
        self.send(AgentFrame::CommandResult(CommandResult {
            request_id: command.request_id.clone(),
            ok,
            message: Some(message.to_string()),
        }));
    }

    fn report_status(&self) {
        let devices = self
            .registry
            .all()
            .into_iter()
            .map(|device| {
                let queue = self.printing.find_queue(&device.name);
                DeviceStatus {
                    connection: self.connections.status(&device.name),
                    paused: queue
                        .as_ref()
                        .map_or(device.paused, |queue| queue.is_paused()),
                    queue_depth: queue
                        .as_ref()
                        .map_or(0, |queue| u32::try_from(queue.depth()).unwrap_or(u32::MAX)),
                    name: device.name,
                }
            })
            .collect();
        self.send(AgentFrame::StatusReport(StatusReport { devices }));
    }

    /// Turns a local state change into a `job.update`, for jobs the server dispatched.
    ///
    /// Reporting is best effort by design. If the link is down when a job finishes, the update is
    /// lost and the server settles the job when this agent next connects and names what it still
    /// holds, which is the right trade for a printer that must keep printing through an outage.
    fn on_job_state(&self, job: &Arc<PrintJob>, state: JobState) {
        let id = job.id();
        {
            let mut dispatched = lock(&self.dispatched);
            if !dispatched.contains(id) {
                drop(dispatched);
                // A job this agent printed for itself, a console test page say. The server never
                // asked for it and has no row to update.
                logging::debug(&format!(
                    "Not reporting job {id} reaching {}: the server did not dispatch it",
                    state.wire()
                ));
                return;
            }
            if state.is_terminal() {
                dispatched.remove(id);
            }
        }
        self.report(
            id,
            state,
            Some(job.lines()),
            Some(u64::try_from(job.byte_count()).unwrap_or(u64::MAX)),
            (state == JobState::Failed).then_some(PRINT_FAILED),
            job.error(),
        );

        // The queue depth just changed. Reporting here is what keeps a draining queue visibly
        // draining rather than jumping when the slow timer next fires.
        self.report_status();
    }

    /// Sends one job update, if the link is up. A code is sent only together with a message.
    fn report(
        &self,
        job_id: &str,
        state: JobState,
        lines: Option<u32>,
        bytes: Option<u64>,
        error_code: Option<&str>,
        error_message: Option<String>,
    ) {
        self.send(AgentFrame::JobUpdate(JobUpdate {
            job_id: job_id.to_string(),
            status: state,
            at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            lines,
            bytes,
            error_code: error_message.as_ref().and(error_code).map(str::to_string),
            error_message,
        }));
    }

    fn send(&self, frame: AgentFrame) {
        let sender = read(&self.sender).clone();
        // Whether the link took it does not matter here: the link logs every frame it drops.
        let _ = sender.send(frame);
    }

    fn log(&self) -> AgentLog {
        read(&self.log).clone()
    }
}

/// Builds the listener that turns job state changes into reports.
///
/// Holds the dispatcher weakly: the print service owns the listener, and the dispatcher owns the
/// print service. A panic is caught and logged rather than let out, because the listener runs on
/// a queue's worker thread and a panic there would stop the queue for every job behind it.
fn reporter(shared: Weak<Shared>) -> JobListener {
    Arc::new(move |job: &Arc<PrintJob>, state: JobState| {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        if let Err(panic) = catch_unwind(AssertUnwindSafe(|| shared.on_job_state(job, state))) {
            logging::error(&format!(
                "Could not report job {} reaching {}: {}",
                job.id(),
                state.wire(),
                panic_message(panic.as_ref())
            ));
        }
    })
}

/// Runs a render, telling a refusal apart from a failure nobody planned for.
fn render_guarded(render: impl FnOnce() -> Result<CompiledJob, ProtocolError>) -> Rendered {
    match catch_unwind(AssertUnwindSafe(render)) {
        Ok(Ok(compiled)) => Rendered::Ok(compiled),
        Ok(Err(refusal)) => Rendered::Refused(refusal.message),
        Err(panic) => Rendered::Crashed(panic_message(panic.as_ref())),
    }
}

/// The reply for a device the registry holds but that has no queue, which means its port never
/// opened.
fn unusable(device: &str) -> String {
    format!("Device '{device}' is not usable on this agent")
}

fn clamp(value: &str, max_units: usize) -> String {
    utf16::truncate(value, max_units).to_string()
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read<T: Clone>(lock: &RwLock<T>) -> T {
    lock.read().unwrap_or_else(PoisonError::into_inner).clone()
}

fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enums::{Codepage, Connection, FlowControl, Linefeed, Parity};
    use crate::print::settings::JobSettings;
    use crate::serial::system::SystemPorts;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<AgentFrame>>);

    impl FrameSender for Recorder {
        fn send(&self, frame: AgentFrame) -> bool {
            lock(&self.0).push(frame);
            true
        }
    }

    fn kitchen() -> Device {
        Device::try_from(DeviceConfig {
            name: "kitchen".to_string(),
            port: "COM3".to_string(),
            baud_rate: 19200,
            data_bits: 8,
            stop_bits: 1,
            parity: Parity::None,
            flow_control: FlowControl::None,
            write_timeout_ms: 5000,
            auto_connect: false,
            auto_reconnect: false,
            reconnect_delay_seconds: 5,
            columns: 32,
            codepage: Codepage::Cp858,
            paused: false,
            max_queue_depth: 10,
            connection: Connection::Serial,
        })
        .unwrap()
    }

    #[test]
    fn tells_a_render_that_panics_apart_from_one_that_refuses() {
        assert!(matches!(
            render_guarded(|| Err(ProtocolError::new("no"))),
            Rendered::Refused(reason) if reason == "no"
        ));
        assert!(matches!(
            render_guarded(|| panic!("widthMult out of range")),
            Rendered::Crashed(detail) if detail == "widthMult out of range"
        ));
    }

    /// A renderer that panics fails the job with a generic reason. The panic's own text is for
    /// this agent's log, not for a job row on someone's screen.
    #[test]
    fn reports_a_crashed_render_without_quoting_it() {
        let provider: Arc<dyn PortProvider> = Arc::new(SystemPorts::new());
        let local = AgentLog::new(Arc::new(NoLink));
        let dispatcher = LinkDispatcher::new(DispatcherDeps {
            registry: Arc::new(DeviceRegistry::new()),
            printing: Arc::new(PrintService::new(
                JobSettings::DEFAULTS,
                Arc::new(|_: &str| None),
                Arc::new(Utc::now),
            )),
            connections: Arc::new(DeviceConnectionManager::new(
                provider.clone(),
                local.reporter(),
            )),
            ports: provider,
            log: local,
            apply_config: Arc::new(|_, _, _| {}),
        });
        let recorder = Arc::new(Recorder::default());
        dispatcher.attach(recorder.clone());
        let job = WireJob {
            job_id: "job-1".to_string(),
            device: "kitchen".to_string(),
            linefeed: Linefeed::Lf,
            lines: Vec::new(),
        };

        dispatcher.shared.accept_rendered(
            &job,
            &kitchen(),
            Rendered::Crashed("widthMult out of range".to_string()),
        );

        let frames = lock(&recorder.0).clone();
        let update = frames
            .iter()
            .find_map(|frame| match frame {
                AgentFrame::JobUpdate(update) => Some(update.clone()),
                _ => None,
            })
            .expect("no job update was sent");
        assert_eq!(update.status, JobState::Failed);
        assert_eq!(update.error_code.as_deref(), Some(UNRENDERABLE));
        assert_eq!(update.error_message.as_deref(), Some(RENDER_CRASHED));
        assert!(
            frames
                .iter()
                .all(|frame| !format!("{frame:?}").contains("widthMult")),
            "{frames:#?}"
        );
    }
}
