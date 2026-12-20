//! Turns a console request body into a printable payload, or explains precisely why it cannot.
//!
//! Every stage runs before the job is queued, so the queue holds finished bytes and an accepted
//! job can only fail for hardware reasons. Stages run cheapest first: limits are enforced before
//! any line is parsed, so an oversized job is refused without doing the work it was trying to
//! provoke.
//!
//! `max_line_chars` is measured on the raw line, tags included. The server can charge a symbol's
//! payload against a separate budget because it already parses the tag to measure the symbol.
//! This side has no such measurement to piggyback on, so a line carrying a long symbol payload is
//! charged for every character it is written with.

use std::fmt;

use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::{Map, Value};

use super::CompiledJob;
use crate::device::settings::{Device, LimitSettings, PrintSettings};
use crate::encoding::{escpos, validator};
use crate::enums::{Codepage, Linefeed};
use crate::markup::images::ImageResolver;
use crate::markup::model::{Directive, Line};
use crate::markup::{fill, parser, wrap};
use crate::util::utf16;

const FIELD_DATA: &str = "data";
const FIELD_LINEFEED: &str = "linefeed";

/// The only keys a request body may carry.
const ALLOWED_FIELDS: [&str; 2] = [FIELD_DATA, FIELD_LINEFEED];

/// A print request that cannot be turned into a payload.
///
/// Carries the stable code callers branch on, a readable message and, where the problem has a
/// position, the line, column and offending character. There is no HTTP status: this agent
/// serves no HTTP, and statuses are the server's to decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrintRequestError {
    /// The stable machine-readable code.
    pub code: &'static str,
    pub message: String,
    /// 1-based line within `data`, when the problem has one.
    pub line: Option<usize>,
    /// 1-based column within that line, when the problem has one.
    pub column: Option<usize>,
    /// The whole offending character, for an unsupported character.
    pub character: Option<String>,
    /// The device's codepage, for an unsupported character.
    pub codepage: Option<Codepage>,
}

impl PrintRequestError {
    /// A problem with the request as a whole.
    fn of(code: &'static str, message: impl Into<String>) -> Self {
        PrintRequestError {
            code,
            message: message.into(),
            line: None,
            column: None,
            character: None,
            codepage: None,
        }
    }

    /// A problem attributable to one line of `data`.
    fn at_line(code: &'static str, line: usize, message: impl Into<String>) -> Self {
        PrintRequestError {
            line: Some(line),
            ..PrintRequestError::of(code, message)
        }
    }

    /// A problem attributable to one character position.
    fn at(code: &'static str, line: usize, column: usize, message: impl Into<String>) -> Self {
        PrintRequestError {
            column: Some(column),
            ..PrintRequestError::at_line(code, line, message)
        }
    }
}

impl fmt::Display for PrintRequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PrintRequestError {}

/// Compiles a request body for the given device.
///
/// `images` is where an `<image>` tag's dots come from, usually [`super::images::for_device`].
pub fn compile(
    body: &str,
    device: &Device,
    images: &dyn ImageResolver,
) -> Result<CompiledJob, PrintRequestError> {
    let root = parse_object(body)?;
    require_known_fields(body, &root)?;

    let data = read_data(&root, &device.limits)?;
    let linefeed = read_linefeed(&root, &device.print)?;

    let lines = lay_out(data, &device.print, images)?;
    let printed = require_output_within_limit(&lines, &device.limits)?;

    Ok(CompiledJob {
        payload: render(&lines, &device.print, linefeed)?,
        lines: printed,
    })
}

// Request shape

fn parse_object(body: &str) -> Result<Map<String, Value>, PrintRequestError> {
    let not_an_object = || PrintRequestError::of("invalid_json", "Body must be a JSON object");

    // A body of nothing but whitespace holds no object, so it gets the same answer as any other
    // body that is not one, not the answer for malformed JSON.
    if body.trim_matches([' ', '\t', '\n', '\r']).is_empty() {
        return Err(not_an_object());
    }
    match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(root)) => Ok(root),
        Ok(_) => Err(not_an_object()),
        Err(_) => Err(PrintRequestError::of(
            "invalid_json",
            "Body is not valid JSON",
        )),
    }
}

/// Rejects a body carrying anything but `data` and `linefeed`.
///
/// Checked rather than ignored, because a caller sending a field this endpoint does not take,
/// such as `wrap`, would otherwise get output it did not ask for and no way to find out why. The
/// first unknown key in document order is the one named.
fn require_known_fields(body: &str, root: &Map<String, Value>) -> Result<(), PrintRequestError> {
    if root
        .keys()
        .all(|key| ALLOWED_FIELDS.contains(&key.as_str()))
    {
        return Ok(());
    }
    // The parsed map is sorted, so the document is read again for the order its keys were
    // written in. It already parsed once, so this cannot fail in practice.
    let keys = serde_json::from_str::<KeyOrder>(body)
        .map(|order| order.0)
        .unwrap_or_else(|_| root.keys().cloned().collect());
    match keys
        .iter()
        .find(|key| !ALLOWED_FIELDS.contains(&key.as_str()))
    {
        None => Ok(()),
        Some(key) => Err(PrintRequestError::of(
            "unknown_field",
            if key == "wrap" {
                "'wrap' is no longer a request field. Use the <wrap> and <nowrap> tags, \
                 which apply to one line."
                    .to_string()
            } else {
                format!("Unknown field '{key}'; this request accepts 'data' and 'linefeed'")
            },
        )),
    }
}

/// An object's keys in the order the document wrote them, values skipped.
struct KeyOrder(Vec<String>);

impl<'de> Deserialize<'de> for KeyOrder {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Keys;

        impl<'de> Visitor<'de> for Keys {
            type Value = KeyOrder;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<KeyOrder, A::Error> {
                let mut keys = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    map.next_value::<IgnoredAny>()?;
                    keys.push(key);
                }
                Ok(KeyOrder(keys))
            }
        }

        deserializer.deserialize_map(Keys)
    }
}

/// Reads and limit-checks the `data` document.
///
/// Lengths are measured on the raw lines in UTF-16 code units, before markup is interpreted, so
/// the totals a client computes match the totals enforced here. Line endings are normalised the
/// way the parser normalises them, so a limit is reported against the line the parser would later
/// report an error against.
fn read_data<'a>(
    root: &'a Map<String, Value>,
    limits: &LimitSettings,
) -> Result<&'a str, PrintRequestError> {
    let text = match root.get(FIELD_DATA) {
        None | Some(Value::Null) => {
            return Err(PrintRequestError::of("missing_field", "'data' is required"));
        }
        Some(Value::Array(_)) => {
            return Err(PrintRequestError::of(
                "invalid_type",
                "'data' is no longer an array of lines. Send one string, with a newline between lines.",
            ));
        }
        Some(Value::String(text)) => text,
        Some(_) => {
            return Err(PrintRequestError::of(
                "invalid_type",
                "'data' must be a string",
            ));
        }
    };

    // Nothing is charged for how many lines the caller wrote. The same content written on half
    // as many lines wraps back to the same printed lines, so what a request costs is bounded where
    // the cost is: the characters here, and the output lines after layout.
    let mut total: u64 = 0;
    for (index, raw) in text.replace("\r\n", "\n").split('\n').enumerate() {
        let line_number = index + 1;
        let length = utf16::len(raw) as u64;
        if length > u64::from(limits.max_line_chars) {
            return Err(PrintRequestError::at_line(
                "line_too_long",
                line_number,
                format!(
                    "At most {} characters are allowed per line, got {length}",
                    limits.max_line_chars
                ),
            ));
        }

        total += length;
        if total > u64::from(limits.max_total_chars) {
            return Err(PrintRequestError::at_line(
                "text_too_large",
                line_number,
                format!(
                    "At most {} characters are allowed in total",
                    limits.max_total_chars
                ),
            ));
        }
    }
    Ok(text)
}

fn read_linefeed(
    root: &Map<String, Value>,
    print: &PrintSettings,
) -> Result<Linefeed, PrintRequestError> {
    match root.get(FIELD_LINEFEED) {
        None | Some(Value::Null) => Ok(print.default_linefeed()),
        Some(Value::String(value)) => Linefeed::parse_loose(value).ok_or_else(|| {
            PrintRequestError::of(
                "invalid_linefeed",
                format!(
                    "Unknown linefeed '{value}'; must be one of: {}",
                    Linefeed::names()
                ),
            )
        }),
        Some(_) => Err(PrintRequestError::of(
            "invalid_type",
            "'linefeed' must be a string",
        )),
    }
}

// Content

/// Parses the whole document, then validates, fills and wraps each parsed line.
///
/// A markup failure carries its own line from the parser. A charset failure does not, so it is
/// attributed to the position of the parsed line it came from, the number the parser would have
/// used had the problem been its to report.
fn lay_out(
    data: &str,
    print: &PrintSettings,
    images: &dyn ImageResolver,
) -> Result<Vec<Line>, PrintRequestError> {
    let parsed = parser::parse_document(data, images).map_err(|error| {
        PrintRequestError::at(error.code, error.line, error.column, error.message)
    })?;

    let mut lines = Vec::with_capacity(parsed.len());
    for (index, line) in parsed.into_iter().enumerate() {
        require_room_on_the_paper(&line, index + 1, print.columns())?;
        let line = without_image_insets(line);
        let checked = validator::validate(line, print.codepage(), print.on_unsupported()).map_err(
            |error| PrintRequestError {
                code: validator::API_CODE,
                message: error.to_string(),
                line: Some(index + 1),
                column: Some(error.column()),
                character: Some(error.character().to_string()),
                codepage: Some(error.codepage()),
            },
        )?;
        // After this no fill remains, which lets the wrapper and the renderer stay ignorant of the
        // tag. It runs after the charset check so an unprintable fill character is reported once,
        // at the column the caller wrote it.
        let filled = fill::resolve(checked, print.columns());
        if filled.wrap.unwrap_or(print.default_wrap()) {
            lines.extend(wrap::wrap(filled, print.columns()));
        } else {
            lines.push(filled);
        }
    }
    Ok(lines)
}

/// Refuses room beside a block that leaves it none of the paper to print on.
///
/// The room the printer can narrow its print area by is bounded by the paper, and an area of no
/// dots prints nothing at all. A symbol is laid out by the printer, so how wide it comes out is not
/// known here: an area left narrower than the symbol is the printer's to handle, and it may skip
/// the symbol. An image's side room is checked as well though it is not used, so the console and
/// the server refuse the same markup.
fn require_room_on_the_paper(
    line: &Line,
    line_number: usize,
    columns: u16,
) -> Result<(), PrintRequestError> {
    let paper = u32::from(columns) * u32::from(escpos::DOTS_PER_COLUMN);
    for directive in &line.directives {
        let (tag, spacing) = match directive {
            Directive::Qr { spacing, .. } => ("qr", spacing),
            Directive::Barcode { spacing, .. } => ("barcode", spacing),
            Directive::Pdf417 { spacing, .. } => ("pdf417", spacing),
            Directive::Image { spacing, .. } => ("image", spacing),
            _ => continue,
        };
        let beside = u32::from(spacing.left) + u32::from(spacing.right);
        if beside > 0 && beside >= paper {
            return Err(PrintRequestError::at_line(
                "invalid_attribute",
                line_number,
                format!(
                    "This <{tag}> takes {beside} dots of room beside it, which leaves nothing of the \
                     {paper} dots this device's paper has. Take room off its sides."
                ),
            ));
        }
    }
    Ok(())
}

/// Leaves out the room beside an image, keeping the room above and below it.
///
/// This agent holds an image only at a share of the whole paper it was synced for, so it cannot
/// print one at a share of a narrower area, and narrowing the area around a raster sized for the
/// paper would cut it off.
fn without_image_insets(mut line: Line) -> Line {
    for directive in &mut line.directives {
        if let Directive::Image { spacing, .. } = directive {
            spacing.left = 0;
            spacing.right = 0;
        }
    }
    line
}

/// Checks the printed line count against the limit and returns it.
fn require_output_within_limit(
    lines: &[Line],
    limits: &LimitSettings,
) -> Result<u32, PrintRequestError> {
    let printed = count_text_lines(lines);
    if printed > limits.max_output_lines as usize {
        return Err(PrintRequestError::of(
            "too_many_output_lines",
            format!(
                "Wrapping produced {printed} lines, more than the limit of {}",
                limits.max_output_lines
            ),
        ));
    }
    // At most the limit, which is itself a u32.
    Ok(printed as u32)
}

/// Counts lines that advance the paper. Directive-only lines do not.
///
/// A symbol or an image is charged nothing here, while on paper it is a block several lines tall.
/// Charging it correctly means knowing how tall it comes out, which means a second symbol-geometry
/// encoder that would have to agree exactly with the server's. Two encoders that drift are a worse
/// failure than an undercharged budget on a console convenience, so the server stays the authority
/// on the line budget.
fn count_text_lines(lines: &[Line]) -> usize {
    lines
        .iter()
        .filter(|line| !line.is_directive_only())
        .count()
}

fn render(
    lines: &[Line],
    print: &PrintSettings,
    linefeed: Linefeed,
) -> Result<Vec<u8>, PrintRequestError> {
    // A symbol encoder refusing its content. The parser checks what it can without an encoder and
    // leaves each symbology's own alphabet and check digits to the encoder, so this is the
    // caller's mistake arriving late and is reported as a bad argument.
    escpos::render(lines, print.codepage(), linefeed, print.columns())
        .map_err(|error| PrintRequestError::of("invalid_tag_argument", error.message()))
}
