//! One printer as the agent knows it, built from the device set the server pushed.
//!
//! Settings are grouped rather than flattened so each consumer depends only on the part it uses:
//! the serial layer takes `serial`, the compile pipeline takes `print` and `limits`.

use std::fmt;
use std::time::Duration;

use crate::enums::{Codepage, Connection, FlowControl, Linefeed, Parity, UnsupportedPolicy};
use crate::link::frames::DeviceConfig;

/// Settings that cannot describe a working device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSettings {
    message: String,
}

impl InvalidSettings {
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for InvalidSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for InvalidSettings {}

/// Serial port settings for one device, as pushed by the server.
///
/// Compared whole when the device set is replaced, so a port handler survives a sync that
/// changed nothing it depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialSettings {
    /// The port name in the form a scan reports it (see
    /// [`PortInfo::name`](crate::serial::system::PortInfo::name)), such as `COM3` or `ttyUSB0`.
    /// A USB printer is `usb/lp0` on Linux and `USB-VVVV-PPPP-<serial>` on Windows.
    pub port: String,
    /// How the port is attached, which decides how it is opened. It must match the kind of the
    /// listed port, or the device is refused.
    pub connection: Connection,
    pub baud_rate: u32,
    pub data_bits: u8,
    pub stop_bits: u8,
    pub parity: Parity,
    pub flow_control: FlowControl,
    /// Whether to open this port when the device first appears.
    pub auto_connect: bool,
    /// Whether to keep retrying after the device disappears.
    pub auto_reconnect: bool,
    pub reconnect_delay_seconds: u32,
    /// How long a write may stall before the job is failed. Without it a wedged printer would
    /// hold its worker forever. On Linux it is the longest stretch with no progress, on Windows
    /// the longest one chunk may take.
    pub write_timeout_ms: u32,
}

impl SerialSettings {
    /// The wait between reconnect attempts.
    pub fn reconnect_delay(&self) -> Duration {
        Duration::from_secs(u64::from(self.reconnect_delay_seconds))
    }

    /// How long a write may stall, as [`SerialSettings::write_timeout_ms`] describes.
    pub fn write_timeout(&self) -> Duration {
        Duration::from_millis(u64::from(self.write_timeout_ms))
    }
}

/// Printing settings for one device.
///
/// `columns` and `codepage` come from the server, which needs them itself to wrap and validate.
/// The rest describe how the agent composes a job of its own, a decision the server has no part
/// in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrintSettings {
    columns: u16,
    codepage: Codepage,
    on_unsupported: UnsupportedPolicy,
    default_wrap: bool,
    default_linefeed: Linefeed,
}

impl PrintSettings {
    /// How the agent treats a character its codepage cannot represent in a job it composed
    /// itself. Rejecting is right for a test page: substituting would make the page claim the
    /// printer supports characters it does not.
    const LOCAL_UNSUPPORTED_POLICY: UnsupportedPolicy = UnsupportedPolicy::Reject;

    /// Whether jobs the agent composes itself are wrapped to the device's column count.
    const LOCAL_WRAP: bool = true;

    /// Line terminator for jobs the agent composes itself.
    const LOCAL_LINEFEED: Linefeed = Linefeed::Lf;

    /// Builds print settings, refusing a paper with no columns.
    ///
    /// The wrapper treats zero columns as one rather than failing, so a zero here would print a
    /// receipt one character wide instead of saying the device is misconfigured.
    pub fn new(
        columns: u16,
        codepage: Codepage,
        on_unsupported: UnsupportedPolicy,
        default_wrap: bool,
        default_linefeed: Linefeed,
    ) -> Result<PrintSettings, InvalidSettings> {
        if columns < 1 {
            return Err(InvalidSettings {
                message: format!("columns must be at least 1, got {columns}"),
            });
        }
        Ok(PrintSettings {
            columns,
            codepage,
            on_unsupported,
            default_wrap,
            default_linefeed,
        })
    }

    /// Print settings for a device the server described.
    ///
    /// The wire carries only the columns and the codepage. Everything else applies solely to jobs
    /// the agent composes for itself from the console, since a dispatched job arrives already
    /// parsed, wrapped and validated.
    pub fn local(columns: u16, codepage: Codepage) -> Result<PrintSettings, InvalidSettings> {
        PrintSettings::new(
            columns,
            codepage,
            Self::LOCAL_UNSUPPORTED_POLICY,
            Self::LOCAL_WRAP,
            Self::LOCAL_LINEFEED,
        )
    }

    /// Printable character columns at normal width, at least one.
    pub fn columns(&self) -> u16 {
        self.columns
    }

    /// The character table the printer is switched to for every job.
    pub fn codepage(&self) -> Codepage {
        self.codepage
    }

    pub fn on_unsupported(&self) -> UnsupportedPolicy {
        self.on_unsupported
    }

    /// Whether a locally composed line is wrapped when it carries no wrap tag.
    pub fn default_wrap(&self) -> bool {
        self.default_wrap
    }

    /// Terminator written after each line of a locally composed job that names none.
    pub fn default_linefeed(&self) -> Linefeed {
        self.default_linefeed
    }
}

/// Bounds the agent enforces on one device's work.
///
/// The server enforces its own limits, but the agent does not take that on trust: a compromised
/// or buggy server must not be able to exhaust this process's memory or monopolise a printer.
/// Only the queue depth is set from the panel. The rest are fixed ceilings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitSettings {
    /// Most UTF-16 code units allowed in one line of a request.
    pub max_line_chars: u32,
    /// Most UTF-16 code units allowed across the whole request.
    pub max_total_chars: u32,
    /// Most text lines allowed after wrapping.
    pub max_output_lines: u32,
    /// Most jobs allowed to be pending for the device at once.
    pub max_queue_depth: u32,
}

impl LimitSettings {
    /// Built-in ceilings, applied to every device.
    pub const DEFAULTS: LimitSettings = LimitSettings {
        max_line_chars: 256,
        max_total_chars: 16384,
        max_output_lines: 300,
        max_queue_depth: 100,
    };

    /// These limits with a different queue depth, the one value the panel sets.
    pub fn with_max_queue_depth(self, depth: u32) -> LimitSettings {
        LimitSettings {
            max_queue_depth: depth,
            ..self
        }
    }
}

/// One printer, with every setting the agent applies to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Unique within this agent.
    pub name: String,
    pub serial: SerialSettings,
    pub print: PrintSettings,
    pub limits: LimitSettings,
    /// Whether the operator has paused this device from the panel.
    pub paused: bool,
}

impl TryFrom<DeviceConfig> for Device {
    type Error = InvalidSettings;

    /// Builds the device the server described.
    ///
    /// Only the queue depth of the limits comes from the wire, the other ceilings stay the
    /// agent's own. Fails only when the paper has no columns.
    fn try_from(config: DeviceConfig) -> Result<Device, InvalidSettings> {
        Ok(Device {
            name: config.name,
            serial: SerialSettings {
                port: config.port,
                connection: config.connection,
                baud_rate: config.baud_rate,
                data_bits: config.data_bits,
                stop_bits: config.stop_bits,
                parity: config.parity,
                flow_control: config.flow_control,
                auto_connect: config.auto_connect,
                auto_reconnect: config.auto_reconnect,
                reconnect_delay_seconds: config.reconnect_delay_seconds,
                write_timeout_ms: config.write_timeout_ms,
            },
            print: PrintSettings::local(config.columns, config.codepage)?,
            limits: LimitSettings::DEFAULTS.with_max_queue_depth(config.max_queue_depth),
            paused: config.paused,
        })
    }
}
