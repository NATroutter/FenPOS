//! The wire contract between the agent and the FenPOS server.
//!
//! Mirrors `fenpos/lib/link/protocol.ts`, which is the definition of record. Changing a shape on
//! one side without the other produces a job the server accepts and the agent then cannot parse:
//! a print that is acknowledged and never appears. The two must move together.
//!
//! These types are deliberately separate from the render model in `crate::markup::model`. The
//! model carries source columns that only mean something while parsing markup, and its
//! directives are built through checked constructors. A wire value says what the frame said,
//! already range-checked by the codec, and is turned into model lines when a job is rendered.

use std::sync::Arc;
use std::time::Duration;

use crate::enums::{
    Align, BarcodeSystem, Codepage, Connection, ConnectionStatus, CutMode, FlowControl, Font,
    JobState, Linefeed, LogLevel, Parity,
};
use crate::print::settings::{AgentSettings, JobSettings};

/// Protocol version this agent implements. Must match `PROTOCOL_VERSION` on the server.
///
/// A server speaking a newer protocol may send directives or frames this agent cannot render.
/// The version turns that into a refusal to connect at all, which an operator sees once, instead
/// of a failure discovered per receipt.
pub const PROTOCOL_VERSION: u32 = 4;

/// A frame the agent sends to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentFrame {
    Hello(Hello),
    JobUpdate(JobUpdate),
    PortsResult(PortsResult),
    CommandResult(CommandResult),
    StatusReport(StatusReport),
    Log(LogLine),
}

impl AgentFrame {
    /// The `type` discriminator written to the wire.
    pub fn type_name(&self) -> &'static str {
        match self {
            AgentFrame::Hello(_) => "hello",
            AgentFrame::JobUpdate(_) => "job.update",
            AgentFrame::PortsResult(_) => "ports.result",
            AgentFrame::CommandResult(_) => "command.result",
            AgentFrame::StatusReport(_) => "status.report",
            AgentFrame::Log(_) => "log",
        }
    }
}

/// The agent's opening frame, sent once per connection.
///
/// Carries no credential: the token is presented in the upgrade request, so a connection that
/// reaches this point is already authenticated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub protocol_version: u32,
    pub agent_version: String,
    /// Operating system and architecture.
    pub platform: String,
    pub hostname: String,
    /// Jobs this agent accepted and has not finished reporting on, or `None` when it has no
    /// answer to give. `None` is not "none": the server settles nothing on the strength of it.
    pub outstanding: Option<Vec<String>>,
}

/// Reports that a job changed state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobUpdate {
    pub job_id: String,
    pub status: JobState,
    /// When the state was reached, ISO-8601 in UTC.
    pub at: String,
    /// Printed lines, or `None` before the job has rendered.
    pub lines: Option<u32>,
    /// Rendered byte count, or `None` before the job has rendered.
    pub bytes: Option<u64>,
    /// Stable failure code, or `None` when the job did not fail.
    pub error_code: Option<String>,
    /// Human-readable failure detail, or `None` when the job did not fail.
    pub error_message: Option<String>,
}

impl JobUpdate {
    /// An update carrying no metrics, for a state change that has none.
    pub fn of(job_id: impl Into<String>, status: JobState, at: impl Into<String>) -> JobUpdate {
        JobUpdate {
            job_id: job_id.into(),
            status,
            at: at.into(),
            lines: None,
            bytes: None,
            error_code: None,
            error_message: None,
        }
    }
}

/// The answer to a ports scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortsResult {
    pub request_id: String,
    pub ports: Vec<SerialPort>,
}

/// One serial port the operating system reports.
///
/// Every field is the operating system's own text. The server treats it as untrusted, because a
/// USB device's descriptor strings are chosen by whoever made the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialPort {
    pub name: String,
    pub description: String,
    /// USB vendor id, or 0 when not a USB device.
    pub vendor_id: i32,
    /// USB product id, or 0 when not a USB device.
    pub product_id: i32,
    /// USB serial number, or empty when the adapter reports none.
    pub serial_number: String,
    /// How the port is attached.
    pub connection: Connection,
}

/// The answer to a device command, in the agent's own words on failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub request_id: String,
    pub ok: bool,
    pub message: Option<String>,
}

/// The observed state of every device on this agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusReport {
    pub devices: Vec<DeviceStatus>,
}

/// One device's observed state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceStatus {
    pub name: String,
    pub connection: ConnectionStatus,
    pub paused: bool,
    /// Jobs waiting, not counting one being written.
    pub queue_depth: u32,
}

/// Something worth recording, forwarded to the server best effort.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub level: LogLevel,
    pub message: String,
    /// The device this concerns, or `None` when it concerns none.
    pub device: Option<String>,
    /// The agent's clock, ISO-8601 in UTC.
    pub at: String,
}

/// A frame the server sends to the agent, already validated by the codec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerFrame {
    Welcome(Welcome),
    ConfigSync(ConfigSync),
    JobDispatch(WireJob),
    /// A request to withdraw a job that has not started printing.
    JobCancel {
        job_id: String,
    },
    /// A request for this machine's serial ports.
    PortsScan {
        request_id: String,
    },
    /// An instruction to act on one printer.
    DeviceCommand {
        kind: DeviceCommandKind,
        request_id: String,
        device: String,
        /// For a test page, the job the server recorded it under. `None` from a server that
        /// records none.
        job_id: Option<String>,
    },
    /// Bytes to write to a printer unmodified. `bytes` is still base64: the size was capped
    /// on the encoded text, and decoding is the handler's job.
    RawWrite {
        request_id: String,
        device: String,
        bytes: String,
    },
}

impl ServerFrame {
    /// The `type` discriminator the frame arrived with.
    pub fn type_name(&self) -> &'static str {
        match self {
            ServerFrame::Welcome(_) => "welcome",
            ServerFrame::ConfigSync(_) => "config.sync",
            ServerFrame::JobDispatch(_) => "job.dispatch",
            ServerFrame::JobCancel { .. } => "job.cancel",
            ServerFrame::PortsScan { .. } => "ports.scan",
            ServerFrame::DeviceCommand { kind, .. } => kind.wire(),
            ServerFrame::RawWrite { .. } => "raw.write",
        }
    }
}

/// Which action a device command asks for. The action is the frame type, so an unknown action
/// fails where an unknown frame does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceCommandKind {
    Connect,
    Disconnect,
    Pause,
    Resume,
    ClearQueue,
    Test,
}

impl DeviceCommandKind {
    /// Every kind in wire order.
    pub const ALL: &'static [DeviceCommandKind] = &[
        DeviceCommandKind::Connect,
        DeviceCommandKind::Disconnect,
        DeviceCommandKind::Pause,
        DeviceCommandKind::Resume,
        DeviceCommandKind::ClearQueue,
        DeviceCommandKind::Test,
    ];

    /// The frame type that carries this action.
    pub fn wire(self) -> &'static str {
        match self {
            DeviceCommandKind::Connect => "device.connect",
            DeviceCommandKind::Disconnect => "device.disconnect",
            DeviceCommandKind::Pause => "device.pause",
            DeviceCommandKind::Resume => "device.resume",
            DeviceCommandKind::ClearQueue => "device.clearQueue",
            DeviceCommandKind::Test => "device.test",
        }
    }

    /// Exact match against the frame type.
    pub fn parse_wire(name: &str) -> Option<DeviceCommandKind> {
        Self::ALL.iter().copied().find(|kind| kind.wire() == name)
    }
}

/// The server's answer to `hello`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    pub protocol_version: i32,
    pub agent_id: String,
    pub agent_name: String,
    /// The server's clock, checked to be an ISO-8601 instant and kept as sent.
    pub server_time: String,
}

/// The authoritative device set, the images behind it, and the settings that govern jobs and
/// the agent's own timing.
///
/// Always a whole snapshot, never a delta, so an agent that missed changes while disconnected
/// converges on reconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigSync {
    pub devices: Vec<DeviceConfig>,
    pub assets: Vec<AssetRaster>,
    /// `None` when the server left the object out or sent null, which is what an older server
    /// does.
    pub jobs: Option<JobsConfig>,
    /// `None` when the server left the object out or sent null.
    pub agent: Option<AgentConfig>,
}

impl ConfigSync {
    /// The job settings to apply: what the server sent, or the defaults when it sent none.
    pub fn job_settings(&self) -> JobSettings {
        self.jobs
            .map_or(JobSettings::DEFAULTS, |jobs| jobs.settings())
    }

    /// The agent timing to apply: what the server sent, or the defaults when it sent none.
    pub fn agent_settings(&self) -> AgentSettings {
        self.agent
            .map_or(AgentSettings::DEFAULTS, |agent| agent.settings())
    }
}

/// A device as the agent needs to know it, every field already range-checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceConfig {
    pub name: String,
    pub port: String,
    pub baud_rate: u32,
    pub data_bits: u8,
    pub stop_bits: u8,
    pub parity: Parity,
    pub flow_control: FlowControl,
    pub write_timeout_ms: u32,
    pub auto_connect: bool,
    pub auto_reconnect: bool,
    pub reconnect_delay_seconds: u32,
    pub columns: u16,
    pub codepage: Codepage,
    pub paused: bool,
    pub max_queue_depth: u32,
    /// Absent on the wire from a server that predates USB printers, which means serial.
    pub connection: Connection,
}

/// One stored image, already reduced to dots by the server for one paper width.
///
/// `data` is one bit per dot, most significant bit first, each row padded to a whole byte, a set
/// bit meaning ink. Its length was checked against the rectangle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRaster {
    pub name: String,
    pub width_dots: u32,
    pub height_dots: u32,
    pub data: Arc<[u8]>,
}

/// Job retention and shutdown settings as the server sent them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobsConfig {
    pub retention_minutes: u32,
    pub max_records: u32,
    pub shutdown_grace_seconds: u32,
}

impl JobsConfig {
    pub fn settings(self) -> JobSettings {
        JobSettings {
            retention: Duration::from_secs(u64::from(self.retention_minutes) * 60),
            max_records: self.max_records,
            shutdown_grace: Duration::from_secs(u64::from(self.shutdown_grace_seconds)),
        }
    }
}

/// Agent timing settings as the server sent them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentConfig {
    pub status_interval_seconds: u32,
    pub eviction_interval_seconds: u32,
    pub queue_poll_ms: u32,
}

impl AgentConfig {
    pub fn settings(self) -> AgentSettings {
        AgentSettings {
            status_interval: Duration::from_secs(u64::from(self.status_interval_seconds)),
            eviction_interval: Duration::from_secs(u64::from(self.eviction_interval_seconds)),
            queue_poll: Duration::from_millis(u64::from(self.queue_poll_ms)),
        }
    }
}

/// A job compiled by the server: parsed, limited, wrapped and validated for its codepage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireJob {
    pub job_id: String,
    pub device: String,
    pub linefeed: Linefeed,
    pub lines: Vec<WireLine>,
}

/// One printed line, as received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireLine {
    pub align: Align,
    /// Possibly empty, for a directive-only line.
    pub spans: Vec<WireSpan>,
    pub directives: Vec<WireDirective>,
}

/// A styled run of text with every style already resolved, so it renders without state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireSpan {
    /// Free of control characters, at most 512 UTF-16 units.
    pub text: String,
    pub bold: bool,
    /// 0 none, 1 or 2 for the two printer weights.
    pub underline: u8,
    pub invert: bool,
    /// 1..8.
    pub width_mult: u8,
    /// 1..8.
    pub height_mult: u8,
    pub font: Font,
}

/// A printer action that is not text, one variant per kind so no variant carries fields that
/// mean nothing for it.
///
/// The horizontal rule the markup offers is expanded to characters by the server, which alone
/// knows the column count, so it never arrives here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireDirective {
    Cut(CutMode),
    /// Lines to advance, 1..255.
    Feed(u8),
    /// ASCII content of 1..4296 characters, module size 1..16.
    Qr {
        content: String,
        size: u8,
        spacing: WireSpacing,
    },
    /// Content of 1..255 characters, 1..253 for Code 128.
    Barcode {
        system: BarcodeSystem,
        content: String,
        spacing: WireSpacing,
    },
    /// ASCII content of 1..1850 characters, error level 0..8, data columns 1..30 as the server
    /// laid the symbol out.
    Pdf417 {
        content: String,
        error_level: u8,
        columns: u8,
        spacing: WireSpacing,
    },
    /// Drawer connector pin, 2 or 5.
    Drawer(u8),
    Image {
        source: ImageSource,
        spacing: WireSpacing,
    },
}

/// The room a job asks for around a block, in dots.
///
/// Every field is optional on the wire and a server that sends none of them gets exactly what
/// it got before they existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireSpacing {
    /// Fed before the block, 0..480.
    pub before: u16,
    /// Fed after the block, 0..480. `None` leaves the renderer's own default in place.
    pub after: Option<u16>,
    /// Taken off the left of the print area while the block prints, 0..4096.
    pub left: u16,
    /// Taken off the right of the print area while the block prints, 0..4096.
    pub right: u16,
}

impl WireSpacing {
    pub const DEFAULT: WireSpacing = WireSpacing {
        before: 0,
        after: None,
        left: 0,
        right: 0,
    };
}

/// Where an image's dots come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// A raster this agent already holds from a `config.sync`, named and at the printed width.
    Ref { name: String, width_dots: u32 },
    /// A raster carried in the job itself, laid out like `AssetRaster::data` and checked against
    /// its rectangle.
    Inline {
        width_dots: u32,
        height_dots: u32,
        data: Arc<[u8]>,
    },
}
