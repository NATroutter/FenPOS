//! Reads and writes link frames.
//!
//! This is the boundary at which the agent stops trusting the server. Authenticating a
//! connection establishes who the peer is, not that everything it sends is sane: a compromised
//! or simply buggy server must not be able to drive this process into an unbounded allocation
//! or hand a printer bytes it cannot render. Every field is therefore checked here, with the
//! same bounds the server applies on its side.
//!
//! Reading is written by hand over a parsed JSON tree rather than derived. A derived reader
//! accepts a missing optional field as absent and an unknown field as noise in ways that are
//! easy to get subtly wrong, and every refusal here has to name the field it refused.
//!
//! Refusal messages quote what the server sent verbatim. Whoever logs one renders it safely.

use std::fmt;
use std::fmt::Write as _;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value};

use super::frames::{
    AgentConfig, AgentFrame, AssetRaster, ConfigSync, DeviceCommandKind, DeviceConfig, ImageSource,
    JobsConfig, ServerFrame, Welcome, WireDirective, WireJob, WireLine, WireSpacing, WireSpan,
};
use super::instant;
use crate::enums::{
    Align, BarcodeSystem, Codepage, Connection, CutMode, FlowControl, Font, Linefeed, Parity,
};
use crate::markup::model;
use crate::util::utf16;

/// Largest frame accepted, in UTF-8 bytes.
///
/// Matches `MAX_FRAME_BYTES` on the server and is measured the same way. Checked before
/// parsing, so an oversized frame is refused without being turned into a tree first.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Most job identifiers one `hello` may carry. Mirrors `MAX_OUTSTANDING_JOBS` on the server.
///
/// An agent holding more than this sends none rather than a truncated list: a partial list is
/// read as "everything else has been abandoned" and would settle jobs that are still printing.
pub const MAX_REPORTED_OUTSTANDING: usize = 1000;

/// Printed lines in one job.
pub const MAX_LINES: usize = 1000;

/// Styled runs within one line.
pub const MAX_SPANS_PER_LINE: usize = 64;

/// UTF-16 units in one span.
pub const MAX_SPAN_CHARS: usize = 512;

/// Directives attached to one line.
pub const MAX_DIRECTIVES_PER_LINE: usize = 8;

/// Devices in one configuration snapshot.
pub const MAX_DEVICES: usize = 256;

/// Longest base64 payload accepted for a raw write. Mirrors the server's own cap.
pub const MAX_RAW_CHARS: usize = 16_384;

/// Rasters one configuration snapshot may carry. Mirrors `IMAGE_LIMITS` on the server.
pub const MAX_SYNCED_RASTERS: usize = 32;

/// Longest base64 payload accepted for one raster, synced or carried in a job.
pub const MAX_RASTER_CHARS: usize = 12 * 1024 * 1024;

/// Widest raster accepted, in dots: far beyond the roughly 576 of the widest common paper.
pub const MAX_RASTER_WIDTH_DOTS: u32 = model::MAX_WIDTH_DOTS;

/// Tallest raster accepted, in dots: what the raster command encodes in its two height bytes.
pub const MAX_RASTER_HEIGHT_DOTS: u32 = model::MAX_HEIGHT_DOTS;

/// Longest identifier accepted. Mirrors `idSchema` and `requestIdSchema` on the server.
pub const MAX_ID_CHARS: usize = 64;

/// Largest QR payload, which is a QR symbol's own maximum alphanumeric capacity.
///
/// Anything past it was never going to scan. It also keeps the payload inside what the store
/// command can declare: a payload long enough to wrap its two length bytes would leave the
/// printer reading the rest of the job as commands.
pub const MAX_QR_CHARS: usize = 4_296;

/// Largest PDF417 payload, from that symbology's own capacity, for the same reasons.
pub const MAX_PDF417_CHARS: usize = 1_850;

/// Largest linear barcode payload.
///
/// The linear barcode command carries its length in a single byte, so a longer payload
/// declares a shorter one and the remainder is read as commands.
pub const MAX_BARCODE_CHARS: usize = 255;

/// Characters the mandatory Code 128 code-set selector occupies ahead of the payload. It counts
/// toward the same one-byte length as the content, so it is not part of what the server may
/// spend.
pub const CODE128_SET_SELECTOR_CHARS: usize = 2;

/// Largest Code 128 payload, leaving room for the selector the renderer always prepends.
/// Every other system keeps the full `MAX_BARCODE_CHARS`, because nothing is prepended to theirs.
pub const MAX_CODE128_CHARS: usize = MAX_BARCODE_CHARS - CODE128_SET_SELECTOR_CHARS;

/// Longest serial port path accepted. Mirrors `deviceConfigSchema.port`.
pub const MAX_PORT_CHARS: usize = 256;

/// Longest agent name accepted. Mirrors the maximum `welcomeSchema.agentName` declares on the
/// server. That field has no minimum there, so there is none here.
pub const MAX_AGENT_NAME_CHARS: usize = 128;

/// Values a JSON object with `fields` members costs against [`MAX_FRAME_TOKENS`]: the `{`, a `:`
/// per member and a `,` between members.
const fn object_values(fields: usize) -> usize {
    2 * fields
}

/// Values the framing of an array of `elements` costs: the `[` and a `,` between elements. Each
/// element's own contents are counted separately.
const fn array_values(elements: usize) -> usize {
    if elements == 0 { 1 } else { elements }
}

/// Members of a span, a device, a synced raster and the inline source of an image directive.
const SPAN_FIELDS: usize = 7;
const DEVICE_FIELDS: usize = 16;
const ASSET_FIELDS: usize = 4;
const IMAGE_DIRECTIVE_FIELDS: usize = 2;
const INLINE_SOURCE_FIELDS: usize = 4;

/// Values in the costliest directive: an image carrying its own dots, which is an object holding
/// an object.
const MAX_DIRECTIVE_VALUES: usize =
    object_values(IMAGE_DIRECTIVE_FIELDS) + object_values(INLINE_SOURCE_FIELDS);

/// Values in one line at every per-line limit: its three members, a full array of spans and a
/// full array of directives.
const MAX_LINE_VALUES: usize = object_values(3)
    + array_values(MAX_SPANS_PER_LINE)
    + MAX_SPANS_PER_LINE * object_values(SPAN_FIELDS)
    + array_values(MAX_DIRECTIVES_PER_LINE)
    + MAX_DIRECTIVES_PER_LINE * MAX_DIRECTIVE_VALUES;

/// Values in a `job.dispatch` at every limit: the envelope, the job's four members and a full
/// array of full lines.
pub const MAX_DISPATCH_VALUES: usize =
    object_values(2) + object_values(4) + array_values(MAX_LINES) + MAX_LINES * MAX_LINE_VALUES;

/// Values in a `config.sync` at every limit: the envelope, a full array of devices, a full array of
/// rasters and both settings objects.
pub const MAX_CONFIG_VALUES: usize = object_values(5)
    + array_values(MAX_DEVICES)
    + MAX_DEVICES * object_values(DEVICE_FIELDS)
    + array_values(MAX_SYNCED_RASTERS)
    + MAX_SYNCED_RASTERS * object_values(ASSET_FIELDS)
    + 2 * object_values(3);

/// The most values any frame the server legitimately sends can hold.
pub const LARGEST_FRAME_TOKENS: usize = if MAX_DISPATCH_VALUES > MAX_CONFIG_VALUES {
    MAX_DISPATCH_VALUES
} else {
    MAX_CONFIG_VALUES
};

/// Steps the value cap moves in, so a small change to a wire limit does not move it.
const FRAME_TOKENS_STEP: usize = 250_000;

/// Most values a frame may hold, counting every `,` `:` `[` and `{` outside a string.
///
/// The byte cap alone does not bound the work of parsing: a frame of nothing but short numbers is
/// a few million values, and each becomes a heap-allocated node in the parsed tree, which costs
/// hundreds of megabytes. This is [`LARGEST_FRAME_TOKENS`] rounded up to the next
/// [`FRAME_TOKENS_STEP`] above it, so the largest frame the wire limits allow always fits with
/// room to spare and a frame past it is refused before any tree is built.
pub const MAX_FRAME_TOKENS: usize =
    (LARGEST_FRAME_TOKENS / FRAME_TOKENS_STEP + 1) * FRAME_TOKENS_STEP;

/// A frame could not be understood.
///
/// Callers on the receive path log it and keep the connection open: one malformed frame must
/// not take a working printer offline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolError {
    /// What was wrong with the frame. It may quote frame content, so render it safely.
    pub message: String,
}

impl ProtocolError {
    pub fn new(message: impl Into<String>) -> ProtocolError {
        ProtocolError {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProtocolError {}

type Fields = Map<String, Value>;
type Result<T> = std::result::Result<T, ProtocolError>;

fn refuse<T>(message: impl Into<String>) -> Result<T> {
    Err(ProtocolError::new(message))
}

/// Parses a frame received from the server.
///
/// Refuses a frame that is oversized, is not one strict JSON object, has a `type` this agent
/// does not know, or fails any field check. A string holding a lone surrogate is not strict JSON.
pub fn read(raw: &str) -> Result<ServerFrame> {
    let size = raw.len();
    if size > MAX_FRAME_BYTES {
        return refuse(format!(
            "frame of {size} bytes exceeds the {MAX_FRAME_BYTES} byte limit"
        ));
    }

    let root = parse_object(raw)?;
    let kind = require_string(&root, "type")?;

    match kind {
        "welcome" => Ok(ServerFrame::Welcome(Welcome {
            protocol_version: require_int(&root, "protocolVersion")?,
            agent_id: require_id(&root, "agentId")?.to_owned(),
            agent_name: require_bounded(&root, "agentName", 0, MAX_AGENT_NAME_CHARS)?.to_owned(),
            server_time: require_timestamp(&root, "serverTime")?.to_owned(),
        })),
        "config.sync" => read_config_sync(&root).map(ServerFrame::ConfigSync),
        "job.dispatch" => read_job(require_object(&root, "job")?).map(ServerFrame::JobDispatch),
        "job.cancel" => Ok(ServerFrame::JobCancel {
            job_id: require_id(&root, "jobId")?.to_owned(),
        }),
        "raw.write" => read_raw_write(&root),
        "ports.scan" => Ok(ServerFrame::PortsScan {
            request_id: require_id(&root, "requestId")?.to_owned(),
        }),
        other => match DeviceCommandKind::parse_wire(other) {
            Some(kind) => Ok(ServerFrame::DeviceCommand {
                kind,
                request_id: require_id(&root, "requestId")?.to_owned(),
                device: require_slug(&root, "device")?.to_owned(),
                job_id: optional_id(&root, "jobId")?.map(str::to_owned),
            }),
            // A newer server may send frames this agent has no need to understand. The caller
            // logs and ignores the refusal rather than closing the link over it.
            None => refuse(format!("unknown frame type '{other}'")),
        },
    }
}

/// Parses the text as one JSON object.
///
/// A leading byte order mark is skipped. Text that holds no value at all reads as "not an
/// object" rather than "not JSON", since there was nothing malformed in it.
fn parse_object(raw: &str) -> Result<Fields> {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if text
        .trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
        .is_empty()
    {
        return refuse("frame was not a JSON object");
    }
    if exceeds_value_cap(text) {
        return refuse(format!("frame has more than {MAX_FRAME_TOKENS} values"));
    }
    // The parser's own depth limit turns pathological nesting into an error before it can
    // exhaust the stack.
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(fields)) => Ok(fields),
        Ok(_) => refuse("frame was not a JSON object"),
        Err(_) => refuse("frame was not valid JSON"),
    }
}

/// Whether the text holds more than [`MAX_FRAME_TOKENS`] values, counted without building
/// anything.
///
/// One pass over the bytes, allocating nothing. A `"` outside a string opens one and a `"` inside
/// one closes it unless a backslash escaped it, so brackets, colons and commas within text are not
/// counted. Every byte of a multi-byte character is above 0x7F, so none can be mistaken for a
/// quote, a backslash or a separator. It stops at the first value past the cap.
fn exceeds_value_cap(text: &str) -> bool {
    let mut values = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for &byte in text.as_bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else {
            match byte {
                b'"' => in_string = true,
                b',' | b':' | b'[' | b'{' => {
                    values += 1;
                    if values > MAX_FRAME_TOKENS {
                        return true;
                    }
                }
                _ => {}
            }
        }
    }
    false
}

/// Reads a raw write, bounding the payload before anything decodes it.
///
/// The cap is applied to the encoded text rather than the decoded bytes, so an oversized
/// payload is refused without allocating the array it was asking for.
fn read_raw_write(root: &Fields) -> Result<ServerFrame> {
    let bytes = require_string(root, "bytes")?;
    let encoded = utf16::len(bytes);
    if encoded > MAX_RAW_CHARS {
        return refuse(format!(
            "raw write of {encoded} encoded characters exceeds the {MAX_RAW_CHARS} limit"
        ));
    }
    Ok(ServerFrame::RawWrite {
        request_id: require_id(root, "requestId")?.to_owned(),
        device: require_slug(root, "device")?.to_owned(),
        bytes: bytes.to_owned(),
    })
}

fn read_config_sync(root: &Fields) -> Result<ConfigSync> {
    let device_array = require_array(root, "devices", MAX_DEVICES)?;
    let mut devices = Vec::with_capacity(device_array.len());
    for element in device_array {
        devices.push(read_device(as_object(element, "device")?)?);
    }

    let asset_array = require_array(root, "assets", MAX_SYNCED_RASTERS)?;
    let mut assets = Vec::with_capacity(asset_array.len());
    for element in asset_array {
        let asset = as_object(element, "asset")?;
        let raster = read_raster(asset)?;
        assets.push(AssetRaster {
            name: require_slug(asset, "name")?.to_owned(),
            width_dots: raster.width_dots,
            height_dots: raster.height_dots,
            data: raster.packed,
        });
    }

    // Both objects are optional on the wire, but once present every field inside is required
    // and bounded like every other field on this frame.
    let jobs = optional_object(root, "jobs")?.map(read_jobs).transpose()?;
    let agent = optional_object(root, "agent")?
        .map(read_agent)
        .transpose()?;

    Ok(ConfigSync {
        devices,
        assets,
        jobs,
        agent,
    })
}

fn read_device(device: &Fields) -> Result<DeviceConfig> {
    Ok(DeviceConfig {
        name: require_slug(device, "name")?.to_owned(),
        port: require_bounded(device, "port", 1, MAX_PORT_CHARS)?.to_owned(),
        baud_rate: require_bounded_int(device, "baudRate", 50, 4_000_000)? as u32,
        data_bits: require_bounded_int(device, "dataBits", 5, 8)? as u8,
        stop_bits: require_bounded_int(device, "stopBits", 1, 2)? as u8,
        parity: require_enum(device, "parity", "Parity", Parity::parse_wire)?,
        flow_control: require_enum(
            device,
            "flowControl",
            "FlowControl",
            FlowControl::parse_wire,
        )?,
        write_timeout_ms: require_bounded_int(device, "writeTimeoutMs", 100, 120_000)? as u32,
        auto_connect: require_boolean(device, "autoConnect")?,
        auto_reconnect: require_boolean(device, "autoReconnect")?,
        reconnect_delay_seconds: require_bounded_int(device, "reconnectDelaySeconds", 1, 3600)?
            as u32,
        columns: require_bounded_int(device, "columns", 1, 255)? as u16,
        codepage: require_enum(device, "codepage", "Codepage", Codepage::parse_wire)?,
        paused: require_boolean(device, "paused")?,
        max_queue_depth: require_bounded_int(device, "maxQueueDepth", 1, 10_000)? as u32,
        connection: optional_enum(device, "connection", "Connection", Connection::parse_wire)?
            .unwrap_or(Connection::Serial),
    })
}

fn read_jobs(jobs: &Fields) -> Result<JobsConfig> {
    Ok(JobsConfig {
        retention_minutes: require_bounded_int(jobs, "retentionMinutes", 1, 40_320)? as u32,
        max_records: require_bounded_int(jobs, "maxRecords", 100, 1_000_000)? as u32,
        shutdown_grace_seconds: require_bounded_int(jobs, "shutdownGraceSeconds", 1, 300)? as u32,
    })
}

fn read_agent(agent: &Fields) -> Result<AgentConfig> {
    Ok(AgentConfig {
        status_interval_seconds: require_bounded_int(agent, "statusIntervalSeconds", 5, 300)?
            as u32,
        eviction_interval_seconds: require_bounded_int(agent, "evictionIntervalSeconds", 10, 3_600)?
            as u32,
        queue_poll_ms: require_bounded_int(agent, "queuePollMs", 20, 2_000)? as u32,
    })
}

/// A raster as `read_raster` read it, before it is put into the value it belongs to.
struct Raster {
    width_dots: u32,
    height_dots: u32,
    packed: Arc<[u8]>,
}

/// Reads a raster: its rectangle, and the bits that fill it.
///
/// The size check is the one that matters. The raster command declares how many bytes follow
/// and the printer then reads exactly that many, so a raster whose bits fall short of its
/// declared rectangle does not print a short image. The printer waits for bytes that never
/// arrive and consumes the rest of the job as image data, which ends in a power cycle rather
/// than a failed job.
///
/// The encoded length is capped before anything is decoded, so an oversized payload is refused
/// without allocating what it was asking for. Decoding is strict: the standard alphabet with
/// canonical padding, no whitespace, and no stray bits after the last byte, which is exactly
/// what the server writes.
fn read_raster(raster: &Fields) -> Result<Raster> {
    let width_dots =
        require_bounded_int(raster, "widthDots", 1, MAX_RASTER_WIDTH_DOTS as i32)? as u32;
    let height_dots =
        require_bounded_int(raster, "heightDots", 1, MAX_RASTER_HEIGHT_DOTS as i32)? as u32;

    let data = require_string(raster, "data")?;
    let encoded = utf16::len(data);
    if encoded > MAX_RASTER_CHARS {
        return refuse(format!(
            "raster of {encoded} encoded characters exceeds the {MAX_RASTER_CHARS} limit"
        ));
    }

    let packed = STANDARD
        .decode(data)
        .map_err(|_| ProtocolError::new("field 'data' was not valid base64"))?;

    let expected = (width_dots as usize).div_ceil(8) * height_dots as usize;
    if packed.len() != expected {
        return refuse(format!(
            "a {width_dots}x{height_dots} raster is {expected} bytes of one bit per dot, but {} arrived",
            packed.len()
        ));
    }

    Ok(Raster {
        width_dots,
        height_dots,
        packed: packed.into(),
    })
}

fn read_job(job: &Fields) -> Result<WireJob> {
    let line_array = require_array(job, "lines", MAX_LINES)?;
    let mut lines = Vec::with_capacity(line_array.len());
    for element in line_array {
        lines.push(read_line(as_object(element, "line")?)?);
    }

    Ok(WireJob {
        job_id: require_id(job, "jobId")?.to_owned(),
        device: require_slug(job, "device")?.to_owned(),
        linefeed: require_enum(job, "linefeed", "Linefeed", Linefeed::parse_wire)?,
        lines,
    })
}

fn read_line(line: &Fields) -> Result<WireLine> {
    let span_array = require_array(line, "spans", MAX_SPANS_PER_LINE)?;
    let mut spans = Vec::with_capacity(span_array.len());
    for element in span_array {
        let span = as_object(element, "span")?;
        spans.push(WireSpan {
            text: require_printable(span, "text", MAX_SPAN_CHARS)?.to_owned(),
            bold: require_boolean(span, "bold")?,
            underline: require_bounded_int(span, "underline", 0, 2)? as u8,
            invert: require_boolean(span, "invert")?,
            width_mult: require_bounded_int(span, "widthMult", 1, 8)? as u8,
            height_mult: require_bounded_int(span, "heightMult", 1, 8)? as u8,
            font: require_enum(span, "font", "Font", Font::parse_wire)?,
        });
    }

    let directive_array = require_array(line, "directives", MAX_DIRECTIVES_PER_LINE)?;
    let mut directives = Vec::with_capacity(directive_array.len());
    for element in directive_array {
        directives.push(read_directive(element)?);
    }

    Ok(WireLine {
        align: require_enum(line, "align", "Align", Align::parse_wire)?,
        spans,
        directives,
    })
}

/// Reads one directive, refusing any type this agent cannot render.
///
/// The refusal is what the protocol version exists to prevent reaching: a server speaking a
/// newer protocol would otherwise send a directive this agent fails the job on, receipt by
/// receipt, instead of being turned away once at the handshake.
pub fn read_directive(directive: &Value) -> Result<WireDirective> {
    let directive = as_object(directive, "directive")?;
    let kind = require_string(directive, "type")?;

    match kind {
        "CUT" => Ok(WireDirective::Cut(require_enum(
            directive,
            "mode",
            "CutMode",
            CutMode::parse_wire,
        )?)),
        // Bounded to one byte because that is what the feed command encodes. A larger value
        // would be silently truncated by the printer.
        "FEED" => Ok(WireDirective::Feed(
            require_bounded_int(directive, "lines", 1, 255)? as u8,
        )),
        "QR" => Ok(WireDirective::Qr {
            content: require_ascii_content(directive, MAX_QR_CHARS)?.to_owned(),
            size: require_bounded_int(directive, "size", 1, 16)? as u8,
            spacing: read_spacing(directive)?,
        }),
        "BARCODE" => {
            let system = require_enum(
                directive,
                "system",
                "BarcodeSystem",
                BarcodeSystem::parse_wire,
            )?;
            // Code 128 alone carries a selector ahead of its content, so it alone loses
            // characters to it.
            let max = if system == BarcodeSystem::Code128 {
                MAX_CODE128_CHARS
            } else {
                MAX_BARCODE_CHARS
            };
            Ok(WireDirective::Barcode {
                system,
                content: require_content(directive, max)?.to_owned(),
                spacing: read_spacing(directive)?,
            })
        }
        // The column count is bounded 1..30 rather than 0..30: zero is what the printer reads
        // as "printer decides", and a server that meant that would be sending a symbol it could
        // not have charged a line budget for.
        "PDF417" => Ok(WireDirective::Pdf417 {
            content: require_ascii_content(directive, MAX_PDF417_CHARS)?.to_owned(),
            error_level: require_bounded_int(directive, "errorLevel", 0, 8)? as u8,
            columns: require_bounded_int(directive, "columns", 1, 30)? as u8,
            spacing: read_spacing(directive)?,
        }),
        "DRAWER" => Ok(WireDirective::Drawer(require_drawer_pin(directive)?)),
        "IMAGE" => Ok(WireDirective::Image {
            source: read_image(require_object(directive, "source")?)?,
            spacing: read_spacing(directive)?,
        }),
        other => refuse(format!("unknown directive type '{other}'")),
    }
}

/// The most a job may feed on one side of a block: a margin and a pad of 240 dots each, added.
/// More than one `ESC J` carries, so the renderer sends it as several.
pub const MAX_FEED_DOTS: i32 = 480;

/// Reads the room a job asks for around a block. Every field may be absent.
///
/// The insets are bounded to the widest raster, past which they could not be taking anything off
/// a real print area.
fn read_spacing(directive: &Fields) -> Result<WireSpacing> {
    Ok(WireSpacing {
        before: optional_bounded_int(directive, "feedBefore", 0, MAX_FEED_DOTS)?.unwrap_or(0)
            as u16,
        after: optional_bounded_int(directive, "feedAfter", 0, MAX_FEED_DOTS)?
            .map(|dots| dots as u16),
        left: optional_bounded_int(directive, "insetLeft", 0, MAX_RASTER_WIDTH_DOTS as i32)?
            .unwrap_or(0) as u16,
        right: optional_bounded_int(directive, "insetRight", 0, MAX_RASTER_WIDTH_DOTS as i32)?
            .unwrap_or(0) as u16,
    })
}

fn optional_bounded_int(parent: &Fields, field: &str, min: i32, max: i32) -> Result<Option<i32>> {
    match parent.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => require_bounded_int(parent, field, min, max).map(Some),
    }
}

/// Reads an image, which arrives either as a reference to a synced raster or carrying its own
/// dots. The server has already decided which, so this only reads what it decided.
fn read_image(source: &Fields) -> Result<ImageSource> {
    let kind = require_string(source, "kind")?;

    match kind {
        "REF" => Ok(ImageSource::Ref {
            name: require_slug(source, "ref")?.to_owned(),
            width_dots: require_bounded_int(source, "widthDots", 1, MAX_RASTER_WIDTH_DOTS as i32)?
                as u32,
        }),
        "INLINE" => {
            let raster = read_raster(source)?;
            Ok(ImageSource::Inline {
                width_dots: raster.width_dots,
                height_dots: raster.height_dots,
                data: raster.packed,
            })
        }
        other => refuse(format!("unknown image source '{other}'")),
    }
}

/// Reads a symbol's payload, refusing an empty one and one longer than the command can declare.
///
/// An empty symbol is not a smaller symbol: there is nothing for the encoder to lay out, and it
/// would fail further down with a message that names nothing in the job.
fn require_content(directive: &Fields, max: usize) -> Result<&str> {
    let content = require_string(directive, "content")?;
    if content.is_empty() {
        return refuse("field 'content' must not be empty");
    }
    let length = utf16::len(content);
    if length > max {
        return refuse(format!(
            "field 'content' of {length} characters exceeds the {max} this symbol's command can declare"
        ));
    }
    Ok(content)
}

/// Reads a two-dimensional symbol's payload, refusing anything outside ASCII.
///
/// The symbol's store command declares a length counted in characters while the bytes written
/// are UTF-8. One character above U+007F makes the two disagree, and the printer reads a
/// truncated payload as a valid symbol: it scans, and it scans as the wrong thing. The server
/// refuses the same content at compile time. This is the backstop for a server that did not.
/// The linear symbologies need no equivalent because their alphabets are ASCII already.
fn require_ascii_content(directive: &Fields, max: usize) -> Result<&str> {
    let content = require_content(directive, max)?;
    let mut index = 0;
    for character in content.chars() {
        if !character.is_ascii() {
            return refuse(format!(
                "field 'content' must be ASCII; '{character}' at index {index} cannot be encoded into a symbol this agent can size correctly"
            ));
        }
        index += character.len_utf16();
    }
    Ok(content)
}

/// Reads a cash drawer pin: a pair rather than a range, because the connector has two pins and
/// 3 is not a smaller 5.
fn require_drawer_pin(directive: &Fields) -> Result<u8> {
    let pin = require_int(directive, "pin")?;
    if pin != 2 && pin != 5 {
        return refuse(format!("field 'pin' must be 2 or 5, got {pin}"));
    }
    Ok(pin as u8)
}

// ---------------------------------------------------------------------
// Field readers. Each states what was wrong rather than yielding a default.
// ---------------------------------------------------------------------

fn require_object<'a>(parent: &'a Fields, field: &str) -> Result<&'a Fields> {
    match parent.get(field) {
        Some(Value::Object(fields)) => Ok(fields),
        _ => refuse(format!("field '{field}' must be an object")),
    }
}

/// Reads an object the frame may leave out.
///
/// Absent and JSON null both read as `None`. A value of any other type is refused, so an
/// optional field cannot become a way to slip a wrong-typed value past the codec.
fn optional_object<'a>(parent: &'a Fields, field: &str) -> Result<Option<&'a Fields>> {
    match parent.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => require_object(parent, field).map(Some),
    }
}

fn as_object<'a>(element: &'a Value, what: &str) -> Result<&'a Fields> {
    match element {
        Value::Object(fields) => Ok(fields),
        _ => refuse(format!("{what} must be an object")),
    }
}

fn require_array<'a>(parent: &'a Fields, field: &str, max: usize) -> Result<&'a [Value]> {
    let Some(Value::Array(array)) = parent.get(field) else {
        return refuse(format!("field '{field}' must be an array"));
    };
    if array.len() > max {
        return refuse(format!(
            "field '{field}' has {} entries, limit is {max}",
            array.len()
        ));
    }
    Ok(array)
}

fn require_string<'a>(parent: &'a Fields, field: &str) -> Result<&'a str> {
    match parent.get(field) {
        Some(Value::String(value)) => Ok(value),
        _ => refuse(format!("field '{field}' must be a string")),
    }
}

/// Reads a string whose length in UTF-16 units lies in `min..=max`. `min` is 1 wherever the
/// server requires a non-empty value.
fn require_bounded<'a>(parent: &'a Fields, field: &str, min: usize, max: usize) -> Result<&'a str> {
    let value = require_string(parent, field)?;
    let length = utf16::len(value);
    if length < min || length > max {
        return refuse(format!(
            "field '{field}' must be {min}..{max} characters, got {length}"
        ));
    }
    Ok(value)
}

/// Reads an ISO-8601 instant, kept as the text the server sent.
///
/// Parsed rather than merely typed, because the value is only useful if it is a time: the
/// server documents it as the clock an agent with a wrong one can align against.
fn require_timestamp<'a>(parent: &'a Fields, field: &str) -> Result<&'a str> {
    let value = require_string(parent, field)?;
    if !instant::is_instant(value) {
        return refuse(format!(
            "field '{field}' must be an ISO-8601 instant, got '{value}'"
        ));
    }
    Ok(value)
}

/// Reads text that will be written to a printer, refusing anything it would read as a command.
///
/// The renderer writes span text through the device's codepage, and every codepage maps U+001B
/// to 0x1B, so a control character in a span is a printer command by the time it reaches the
/// port. The markup parsers on both sides already refuse control characters in text, which is
/// why no legitimate job carries one. This is the same rule stated at the wire, where a
/// compromised server is the one writing the text.
fn require_printable<'a>(parent: &'a Fields, field: &str, max: usize) -> Result<&'a str> {
    let value = require_string(parent, field)?;
    let length = utf16::len(value);
    if length > max {
        return refuse(format!(
            "field '{field}' of {length} characters exceeds {max}"
        ));
    }
    for (index, unit) in value.encode_utf16().enumerate() {
        if is_control(unit) {
            return refuse(format!(
                "field '{field}' holds U+{unit:04X} at index {index}, which a printer reads as a command"
            ));
        }
    }
    Ok(value)
}

/// Whether a UTF-16 unit would be consumed by a printer as a command rather than printed:
/// C0 including tab, DEL, and C1. The markup parser applies the same rule.
fn is_control(unit: u16) -> bool {
    unit < 0x20 || unit == 0x7F || (0x80..=0x9F).contains(&unit)
}

/// Reads an identifier: 1..64 characters of the alphabet every id on this protocol shares.
///
/// Looser than a slug, since an identifier is never written into a path, but restricted for the
/// same reason: every log line that names a job or a request interpolates one, and a newline in
/// it produces an entry that reads exactly like a real one.
fn require_id<'a>(parent: &'a Fields, field: &str) -> Result<&'a str> {
    let value = require_bounded(parent, field, 1, MAX_ID_CHARS)?;
    let valid = value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !valid {
        return refuse(format!(
            "field '{field}' must be letters, digits, dashes or underscores"
        ));
    }
    Ok(value)
}

/// Reads an identifier the frame may leave out or send as null, bounded the same way when it
/// is present.
fn optional_id<'a>(parent: &'a Fields, field: &str) -> Result<Option<&'a str>> {
    match parent.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => require_id(parent, field).map(Some),
    }
}

/// Reads a name: an identifier that is also a slug, `^[a-z0-9][a-z0-9_-]*$`.
///
/// Restricting the shape here is what lets every consumer downstream stop escaping: a name that
/// cannot contain a newline, an escape or a brace cannot forge a log line, cannot retitle an
/// operator's terminal, and cannot be refused by the server when it comes back on a status
/// report.
fn require_slug<'a>(parent: &'a Fields, field: &str) -> Result<&'a str> {
    let value = require_id(parent, field)?;
    let lower = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let bytes = value.as_bytes();
    let valid = lower(bytes[0])
        && bytes[1..]
            .iter()
            .all(|&b| lower(b) || b == b'_' || b == b'-');
    if !valid {
        return refuse(format!(
            "field '{field}' must be lowercase alphanumeric with dashes or underscores, got '{value}'"
        ));
    }
    Ok(value)
}

fn require_boolean(parent: &Fields, field: &str) -> Result<bool> {
    match parent.get(field) {
        Some(Value::Bool(value)) => Ok(*value),
        _ => refuse(format!("field '{field}' must be a boolean")),
    }
}

/// Reads a whole number in any JSON spelling, so `1.0` and `1e2` pass and `1.5` does not.
///
/// The number's text is parsed to the nearest double, where a value too large for any integer
/// becomes infinite and is refused as not whole. A finite whole value outside the 32-bit range
/// saturates at its edge rather than wrapping, so an absurd number lands outside every bound
/// instead of inside a small one.
fn require_int(parent: &Fields, field: &str) -> Result<i32> {
    let Some(Value::Number(number)) = parent.get(field) else {
        return refuse(format!("field '{field}' must be a number"));
    };
    let Ok(value) = number.as_str().parse::<f64>() else {
        return refuse(format!("field '{field}' must be a number"));
    };
    if value != value.floor() || value.is_infinite() {
        return refuse(format!("field '{field}' must be a whole number"));
    }
    Ok(value as i32)
}

fn require_bounded_int(parent: &Fields, field: &str, min: i32, max: i32) -> Result<i32> {
    let value = require_int(parent, field)?;
    if value < min || value > max {
        return refuse(format!("field '{field}' must be {min}..{max}, got {value}"));
    }
    Ok(value)
}

/// Reads an enum constant by its exact name. `type_name` is how the refusal names the set.
fn require_enum<E>(
    parent: &Fields,
    field: &str,
    type_name: &str,
    parse: fn(&str) -> Option<E>,
) -> Result<E> {
    let raw = require_string(parent, field)?;
    match parse(raw) {
        Some(value) => Ok(value),
        None => refuse(format!(
            "field '{field}' has no value '{raw}' in {type_name}"
        )),
    }
}

/// Reads an enum constant that may be missing or null, which gives `None`. Anything else must be
/// a known name, so a misspelt value is refused rather than quietly replaced by a default.
fn optional_enum<E>(
    parent: &Fields,
    field: &str,
    type_name: &str,
    parse: fn(&str) -> Option<E>,
) -> Result<Option<E>> {
    match parent.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => require_enum(parent, field, type_name, parse).map(Some),
    }
}

/// Serialises a frame for transmission.
///
/// Fields are written in a fixed order with the `type` discriminator last, and absent optional
/// fields are left out rather than written as null, because the server's schema treats them as
/// optional and a literal null would fail its validation.
pub fn write(frame: &AgentFrame) -> String {
    let mut object = ObjectWriter::new();
    match frame {
        AgentFrame::Hello(hello) => {
            object.number("protocolVersion", hello.protocol_version);
            object.string("agentVersion", &hello.agent_version);
            object.string("platform", &hello.platform);
            object.string("hostname", &hello.hostname);
            if let Some(outstanding) = &hello.outstanding {
                object.raw(
                    "outstanding",
                    &array(outstanding.iter().map(|id| {
                        let mut quoted = String::new();
                        push_string(&mut quoted, id);
                        quoted
                    })),
                );
            }
        }
        AgentFrame::JobUpdate(update) => {
            object.string("jobId", &update.job_id);
            object.string("status", update.status.wire());
            object.string("at", &update.at);
            if let Some(lines) = update.lines {
                object.number("lines", lines);
            }
            if let Some(bytes) = update.bytes {
                object.number("bytes", bytes);
            }
            object.optional_string("errorCode", update.error_code.as_deref());
            object.optional_string("errorMessage", update.error_message.as_deref());
        }
        AgentFrame::PortsResult(result) => {
            object.string("requestId", &result.request_id);
            object.raw(
                "ports",
                &array(result.ports.iter().map(|port| {
                    let mut entry = ObjectWriter::new();
                    entry.string("name", &port.name);
                    entry.string("description", &port.description);
                    entry.number("vendorId", port.vendor_id);
                    entry.number("productId", port.product_id);
                    entry.string("serialNumber", &port.serial_number);
                    entry.string("connection", port.connection.wire());
                    entry.finish()
                })),
            );
        }
        AgentFrame::CommandResult(result) => {
            object.string("requestId", &result.request_id);
            object.boolean("ok", result.ok);
            object.optional_string("message", result.message.as_deref());
        }
        AgentFrame::StatusReport(report) => {
            object.raw(
                "devices",
                &array(report.devices.iter().map(|device| {
                    let mut entry = ObjectWriter::new();
                    entry.string("name", &device.name);
                    entry.string("connection", device.connection.wire());
                    entry.boolean("paused", device.paused);
                    entry.number("queueDepth", device.queue_depth);
                    entry.finish()
                })),
            );
        }
        AgentFrame::Log(line) => {
            object.string("level", line.level.wire());
            object.string("message", &line.message);
            object.optional_string("device", line.device.as_deref());
            object.string("at", &line.at);
        }
    }
    object.string("type", frame.type_name());
    object.finish()
}

/// Builds one JSON object, member by member, in the order the members are added.
struct ObjectWriter {
    out: String,
    empty: bool,
}

impl ObjectWriter {
    fn new() -> ObjectWriter {
        ObjectWriter {
            out: String::from("{"),
            empty: true,
        }
    }

    fn key(&mut self, key: &str) {
        if !self.empty {
            self.out.push(',');
        }
        self.empty = false;
        push_string(&mut self.out, key);
        self.out.push(':');
    }

    fn string(&mut self, key: &str, value: &str) {
        self.key(key);
        push_string(&mut self.out, value);
    }

    fn optional_string(&mut self, key: &str, value: Option<&str>) {
        if let Some(value) = value {
            self.string(key, value);
        }
    }

    fn number(&mut self, key: &str, value: impl fmt::Display) {
        self.key(key);
        let _ = write!(self.out, "{value}");
    }

    fn boolean(&mut self, key: &str, value: bool) {
        self.key(key);
        self.out.push_str(if value { "true" } else { "false" });
    }

    /// Adds a member whose value is already JSON text.
    fn raw(&mut self, key: &str, json: &str) {
        self.key(key);
        self.out.push_str(json);
    }

    fn finish(mut self) -> String {
        self.out.push('}');
        self.out
    }
}

/// Joins already-serialised values into a JSON array.
fn array(values: impl Iterator<Item = String>) -> String {
    let mut out = String::from("[");
    for (index, value) in values.enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&value);
    }
    out.push(']');
    out
}

/// Appends `value` as a JSON string.
///
/// Besides what JSON requires, `<`, `>`, `&`, `=` and `'` are escaped, and so are U+2028 and
/// U+2029, which end a line in JavaScript source. A frame stays inert if it is ever embedded in
/// HTML or a script.
fn push_string(out: &mut String, value: &str) {
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{c}' => out.push_str("\\f"),
            '<' | '>' | '&' | '=' | '\'' | '\u{2028}' | '\u{2029}' => {
                let _ = write!(out, "\\u{:04x}", character as u32);
            }
            control if (control as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", control as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
}
