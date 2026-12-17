//! Enumerations shared by the wire protocol, the device configuration and the renderer.
//!
//! Every variant is the CamelCase form of a Java constant and `wire()` returns the Java
//! constant name, which is what travels in frames and configuration files.

macro_rules! wire_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $wire:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            /// Every variant in declaration order.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The constant name used on the wire and in configuration.
            pub fn wire(self) -> &'static str {
                match self {
                    $($name::$variant => $wire),+
                }
            }

            /// Exact match against the constant name.
            pub fn parse_wire(name: &str) -> Option<Self> {
                match name {
                    $($wire => Some($name::$variant),)+
                    _ => None,
                }
            }

            /// Case-insensitive match ignoring surrounding whitespace.
            pub fn parse_loose(name: &str) -> Option<Self> {
                let name = name.trim();
                if name.is_empty() {
                    return None;
                }
                Self::ALL
                    .iter()
                    .copied()
                    .find(|v| v.wire().eq_ignore_ascii_case(name))
            }

            /// All constant names joined by ", " for "must be one of" messages.
            pub fn names() -> String {
                Self::ALL.iter().map(|v| v.wire()).collect::<Vec<_>>().join(", ")
            }
        }
    };
}

wire_enum!(
    /// Horizontal justification of a printed line.
    Align { Left => "LEFT", Center => "CENTER", Right => "RIGHT" }
);

wire_enum!(
    /// Linear barcode symbologies the barcode markup tag can select.
    BarcodeSystem {
        Upca => "UPCA",
        Upce => "UPCE",
        Ean13 => "EAN13",
        Ean8 => "EAN8",
        Code39 => "CODE39",
        Itf => "ITF",
        Codabar => "CODABAR",
        Code93 => "CODE93",
        Code128 => "CODE128",
    }
);

wire_enum!(
    /// Single-byte character tables a printer can be switched to.
    Codepage {
        Cp437 => "CP437",
        Cp850 => "CP850",
        Cp852 => "CP852",
        Cp857 => "CP857",
        Cp858 => "CP858",
        Cp860 => "CP860",
        Cp863 => "CP863",
        Cp865 => "CP865",
        Cp866 => "CP866",
        Cp1250 => "CP1250",
        Cp1251 => "CP1251",
        Cp1252 => "CP1252",
        Iso8859_7 => "ISO8859_7",
    }
);

impl Codepage {
    /// The `n` of the ESC t command that selects this table.
    pub fn escpos_table(self) -> u8 {
        match self {
            Codepage::Cp437 => 0,
            Codepage::Cp850 => 2,
            Codepage::Cp860 => 3,
            Codepage::Cp863 => 4,
            Codepage::Cp865 => 5,
            Codepage::Cp857 => 13,
            Codepage::Iso8859_7 => 15,
            Codepage::Cp1252 => 16,
            Codepage::Cp866 => 17,
            Codepage::Cp852 => 18,
            Codepage::Cp858 => 19,
            Codepage::Cp1250 => 45,
            Codepage::Cp1251 => 46,
        }
    }

    /// The JDK charset name the Java agent maps this table to.
    pub fn jdk_name(self) -> &'static str {
        match self {
            Codepage::Cp437 => "IBM437",
            Codepage::Cp850 => "IBM850",
            Codepage::Cp852 => "IBM852",
            Codepage::Cp857 => "IBM857",
            Codepage::Cp858 => "IBM00858",
            Codepage::Cp860 => "IBM860",
            Codepage::Cp863 => "IBM863",
            Codepage::Cp865 => "IBM865",
            Codepage::Cp866 => "IBM866",
            Codepage::Cp1250 => "windows-1250",
            Codepage::Cp1251 => "windows-1251",
            Codepage::Cp1252 => "windows-1252",
            Codepage::Iso8859_7 => "ISO-8859-7",
        }
    }
}

wire_enum!(
    /// State of a device's serial connection. Only `Connected` accepts print jobs.
    ConnectionStatus {
        Connected => "CONNECTED",
        Disconnected => "DISCONNECTED",
        NoDevice => "NO_DEVICE",
        FailedToConnect => "FAILED_TO_CONNECT",
    }
);

impl ConnectionStatus {
    /// Human-readable label for console output and the status endpoint.
    pub fn label(self) -> &'static str {
        match self {
            ConnectionStatus::Connected => "Connected",
            ConnectionStatus::Disconnected => "Disconnected",
            ConnectionStatus::NoDevice => "Device not found",
            ConnectionStatus::FailedToConnect => "Connection failed",
        }
    }

    /// Whether the device can currently accept a print job.
    pub fn is_usable(self) -> bool {
        self == ConnectionStatus::Connected
    }
}

wire_enum!(
    /// How completely a cut severs the paper.
    CutMode { Full => "FULL", Partial => "PARTIAL" }
);

wire_enum!(
    /// Serial port flow-control modes.
    FlowControl {
        None => "NONE",
        Rts => "RTS",
        Cts => "CTS",
        Dsr => "DSR",
        Dtr => "DTR",
        XonxoffIn => "XONXOFF_IN",
        XonxoffOut => "XONXOFF_OUT",
    }
);

wire_enum!(
    /// Built-in printer font.
    Font { A => "A", B => "B" }
);

wire_enum!(
    /// Lifecycle of a print job.
    JobState {
        Queued => "QUEUED",
        Printing => "PRINTING",
        Completed => "COMPLETED",
        Failed => "FAILED",
        Cancelled => "CANCELLED",
    }
);

impl JobState {
    /// Whether this state can no longer change.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            JobState::Completed | JobState::Failed | JobState::Cancelled
        )
    }
}

wire_enum!(
    /// Byte sequence written after each rendered line.
    Linefeed { Lf => "LF", Crlf => "CRLF", None => "NONE" }
);

impl Linefeed {
    /// The terminator bytes.
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Linefeed::Lf => &[0x0A],
            Linefeed::Crlf => &[0x0D, 0x0A],
            Linefeed::None => &[],
        }
    }
}

wire_enum!(
    /// Severity of a log line forwarded to the server.
    LogLevel { Debug => "DEBUG", Info => "INFO", Warn => "WARN", Error => "ERROR" }
);

wire_enum!(
    /// Serial port parity modes.
    Parity {
        None => "NONE",
        Odd => "ODD",
        Even => "EVEN",
        Mark => "MARK",
        Space => "SPACE",
    }
);

wire_enum!(
    /// What to do with a character the device's codepage cannot represent.
    UnsupportedPolicy { Reject => "REJECT", Replace => "REPLACE", Strip => "STRIP" }
);
