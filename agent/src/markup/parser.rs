//! Turns the request's `data` string into one `Line` per line of the document.
//!
//! The parser is the boundary that makes the rest of the system safe: markup is the only way a
//! caller can influence printer state, and every byte the printer would read as a command either
//! comes from a recognised tag or is rejected here. A raw control character is never passed
//! through, so a request cannot desynchronise the device.
//!
//! The document is read in two passes, as the panel reads it. The tokenizer reads the whole
//! document first and makes every refusal about how markup is written. This module then builds one
//! `Line` per line of the document from those tokens, making every refusal about what the markup
//! means. A tag such as `<bold>` or `<align>` may open on one line and close on a later one, in
//! which case every line it covers carries its effect.
//!
//! The server's parser and this one must not drift: a tag the panel accepts and this refuses is a
//! job that previews cleanly and then fails behind a printer. Three differences are deliberate.
//! `<drawer>` exists there and not here, so nothing printed from this agent's console can fire a
//! till. The tags the server draws into a raster, and a `<text>` naming a stored font, are refused
//! as server-rendered, so a caller learns which side to send the job to. And a block tag here is
//! emitted rather than measured: there is no symbol encoder and no image decoder on this side,
//! which is why an `<image>` resolves only against rasters the server already synced.

use super::attributes::{self, Attributes};
use super::error::{self, MarkupError};
use super::images::ImageResolver;
use super::model::{Directive, Fill, Line, ModelError, Spacing, Span, SpanStyle};
use super::tag::{self, Kind, MARGIN, PAD, Tag};
use super::tokenizer::{MarkupToken, tokenize};
use crate::enums::{Align, BarcodeSystem, CutMode, Font};

/// Dots per QR module when `<qr>`'s `size` is left off.
const DEFAULT_QR_MODULE_SIZE: i32 = 6;

/// PDF417 error-correction level when `<pdf417>`'s `level` is left off.
const DEFAULT_PDF417_ERROR_LEVEL: i32 = 1;

/// Data columns every PDF417 written in this parser's markup is laid out with.
///
/// A fixed number rather than a measured one, because there is no PDF417 encoder here to ask. A
/// directive must state a column count, since leaving it open lets the firmware pick a layout.
/// Three is the widest layout that fits the narrowest paper this system prints on: a row of `n`
/// data columns is `17 * (n + 4) + 1` modules across at three dots each, so three columns is 360
/// dots and 58mm paper has 384. Longer content prints as more rows rather than being refused,
/// which costs paper and never correctness.
const PDF417_DATA_COLUMNS: i64 = 3;

/// Printed width of `<image>` when its `width` is left off: the whole printable width.
const DEFAULT_IMAGE_WIDTH_PERCENT: i32 = 100;

/// What `<hr>` is drawn with when the tag carries no `char`.
const RULE_CHARACTER: &str = "-";

/// Tags the server draws into a raster rather than sends as printer commands.
///
/// None of these are in `Tag`: this agent has no table, chart or symbol layout engine. They are
/// checked ahead of the tag table so the refusal names what the tag is, rather than reporting it
/// as merely unknown.
const SERVER_TAGS: [&str; 11] = [
    "box", "table", "row", "cell", "chart", "series", "labels", "bar", "check", "list", "item",
];

/// The server tags that are laid out rather than drawn.
///
/// A list is the one thing on that list the server does not turn into a picture, so the refusal
/// says so rather than telling a caller something untrue.
const SERVER_LAID_OUT: [&str; 2] = ["list", "item"];

/// The tags whose breaks may be laying them out: the styling scopes and the line owners.
///
/// Not the tags that enclose data. A break inside `<qr>` or `<image>` is whitespace around a
/// payload, which the block that holds it reads for itself.
const LINE_SCOPES: [Tag; 8] = [
    Tag::Bold,
    Tag::Underline,
    Tag::Invert,
    Tag::Size,
    Tag::Text,
    Tag::Align,
    Tag::Wrap,
    Tag::Nowrap,
];

/// Parses the request's `data` document.
///
/// Returns one line per line of the document. A blank document yields a single line with no
/// spans. `images` supplies the dots for an `<image>` tag.
pub fn parse_document(source: &str, images: &dyn ImageResolver) -> Result<Vec<Line>, MarkupError> {
    Parser::new(source, images).run()
}

/// Parses one line of markup.
///
/// # Panics
///
/// Panics if `source` holds more than one line: callers with a document use `parse_document`.
pub fn parse(source: &str, images: &dyn ImageResolver) -> Result<Line, MarkupError> {
    let normalised = normalise(source);
    assert!(
        !normalised.contains('\n'),
        "parse takes one line, use parse_document"
    );
    let mut lines = parse_document(&normalised, images)?;
    Ok(lines.swap_remove(0))
}

/// Turns `\r\n` into `\n` before anything else sees it, so a line boundary is always exactly one
/// character and every column computed downstream of it is exact.
fn normalise(source: &str) -> String {
    source.replace("\r\n", "\n")
}

/// A paired tag currently open, remembering the style to restore when it closes and the document
/// line it was opened on. By the end of the document the parser has moved on, so an unclosed-tag
/// report needs the tag to carry its own.
struct OpenTag {
    tag: Tag,
    column: usize,
    style_before: SpanStyle,
    line: usize,
}

/// The block tag currently open, and what is being built inside it.
///
/// `content` accumulates the block's text as the scanner passes over it, which keeps that text out
/// of the spans: a line carrying a symbol or an image has to stay directive-only, because such a
/// line advances the paper by a picture's worth of dots rather than one line of type. A block may
/// span several lines of the document. The newlines between them are never appended.
struct OpenBlock {
    tag: Tag,
    column: usize,
    /// The tag's attribute, already checked: a QR module size, a PDF417 error level or an image's
    /// width percentage. Unused for a barcode, which carries a `system` instead.
    value: i32,
    system: Option<BarcodeSystem>,
    /// The room the tag asked for around the block.
    spacing: Spacing,
    content: String,
    line: usize,
}

/// A directive that must be the only thing printed on its line, remembered so the refusal can name
/// it and point at the line and column it was written on.
struct SoleOccupant {
    name: &'static str,
    column: usize,
    error: &'static str,
    line: usize,
}

/// A line-owning tag that has closed, so that content after it is out of scope.
struct ClosedOwner {
    name: &'static str,
    error: &'static str,
}

struct Parser<'a> {
    source: String,
    images: &'a dyn ImageResolver,

    spans: Vec<Span>,
    fills: Vec<Fill>,
    directives: Vec<Directive>,
    open: Vec<OpenTag>,
    pending: String,

    /// Every line finished so far, in document order.
    lines: Vec<Line>,

    /// 1-based document line of the token being handled.
    line: usize,

    style: SpanStyle,
    align: Align,

    /// Whether an alignment tag is currently open. Cleared the moment the open one closes, not at
    /// the end of the line, so a later line may open its own. A second `<align>` written later on
    /// the line it closed on is refused by `require_line_owner_can_open` instead.
    align_seen: bool,

    /// Whether a wrap tag is currently open. `<wrap>` and `<nowrap>` share one slot.
    wrap_seen: bool,

    /// What this line was asked to do about wrapping. `None` defers to the device.
    wrap: Option<bool>,

    /// Whether `align` must fall back to left once the current line ends.
    pending_align_reset: bool,

    /// Whether `wrap` must fall back to `None` once the current line ends.
    pending_wrap_reset: bool,

    closed_owner: Option<ClosedOwner>,

    /// The block tag currently open, or `None` when the scanner is reading ordinary text. Its
    /// presence diverts characters away from `pending`.
    block: Option<OpenBlock>,

    /// The first directive that must occupy its printed line alone, used to report a violation.
    /// The first rather than the last, matching the habit of naming the earliest problem.
    sole_occupant: Option<SoleOccupant>,

    /// Source column where the text currently accumulating in `pending` began.
    pending_column: usize,
}

impl<'a> Parser<'a> {
    fn new(source: &str, images: &'a dyn ImageResolver) -> Self {
        Parser {
            source: normalise(source),
            images,
            spans: Vec::new(),
            fills: Vec::new(),
            directives: Vec::new(),
            open: Vec::new(),
            pending: String::new(),
            lines: Vec::new(),
            line: 1,
            style: SpanStyle::PLAIN,
            align: Align::Left,
            align_seen: false,
            wrap_seen: false,
            wrap: None,
            pending_align_reset: false,
            pending_wrap_reset: false,
            closed_owner: None,
            block: None,
            sole_occupant: None,
            pending_column: 1,
        }
    }

    fn fail(
        &self,
        code: &'static str,
        column: usize,
        detail: &str,
        message: impl Into<String>,
    ) -> MarkupError {
        self.fail_at(code, self.line, column, detail, message)
    }

    fn fail_at(
        &self,
        code: &'static str,
        line: usize,
        column: usize,
        detail: &str,
        message: impl Into<String>,
    ) -> MarkupError {
        MarkupError::new(code, line, column, Some(detail.to_string()), message)
    }

    /// A value the model refused after the attribute reader accepted it. The reader checks the
    /// same ranges, so this only guards against the two drifting apart.
    fn model_refusal(&self, refusal: ModelError, column: usize, detail: &str) -> MarkupError {
        self.fail(
            error::INVALID_TAG_ARGUMENT,
            column,
            detail,
            refusal.message(),
        )
    }

    fn run(mut self) -> Result<Vec<Line>, MarkupError> {
        let tokens = tokenize(&self.source)?;
        for (at, token) in tokens.iter().enumerate() {
            self.line = token.line();
            match token {
                MarkupToken::Text {
                    text,
                    entity,
                    column,
                    ..
                } => self.append_text(text, *entity, *column)?,
                MarkupToken::Open {
                    name,
                    attributes,
                    column,
                    ..
                } => self.open_tag(name, attributes, *column)?,
                MarkupToken::Close { name, column, .. } => self.close_tag(name, *column)?,
                MarkupToken::Break { .. } => {
                    // A block spanning several lines of the document is still one printed line:
                    // the server feeds the paper once for it, so only a break outside a block
                    // ends a line.
                    if self.block.is_none() && !lays_out_a_scope(&tokens, at) {
                        self.end_line()?;
                    }
                }
            }
        }

        if let Some(unclosed) = self.open.last() {
            let name = unclosed.tag.tag_name();
            return Err(self.fail_at(
                error::UNCLOSED_TAG,
                unclosed.line,
                unclosed.column,
                name,
                format!("Tag <{name}> was never closed"),
            ));
        }

        self.end_line()?;

        Ok(self.lines)
    }

    /// Closes out the current line: flushes any pending text, checks that a rule, a symbol or an
    /// image did not have to share this line with anything else, and records the finished line.
    /// Called for every line break outside an open content block, and once more after the loop for
    /// the final line, which the document does not have to end with a newline to have.
    ///
    /// Resets the state local to one printed line but keeps whatever a still-open tag is doing.
    /// A close only schedules a fallback to the default, applied here, after the line it closed
    /// on has been recorded with the value that was actually in effect on it.
    fn end_line(&mut self) -> Result<(), MarkupError> {
        self.flush_pending();
        self.verify_block_scope()?;
        self.lines.push(Line {
            align: self.align,
            wrap: self.wrap,
            spans: std::mem::take(&mut self.spans),
            fills: std::mem::take(&mut self.fills),
            directives: std::mem::take(&mut self.directives),
        });

        self.sole_occupant = None;
        self.closed_owner = None;
        self.pending_column = 1;

        if self.pending_align_reset {
            self.align = Align::Left;
            self.pending_align_reset = false;
        }
        if self.pending_wrap_reset {
            self.wrap = None;
            self.pending_wrap_reset = false;
        }
        Ok(())
    }

    // Text

    /// Adds printable text to the line, or to the open block's payload.
    ///
    /// A decoded entity becomes a span of its own, which keeps every other span's characters
    /// contiguous in the source and so lets a column be reported exactly. Inside a block it joins
    /// the payload instead: `&amp;` is the only way to write an ampersand a symbology is meant to
    /// carry.
    fn append_text(&mut self, text: &str, entity: bool, column: usize) -> Result<(), MarkupError> {
        self.require_inside_line_scope(column)?;
        if let Some(block) = self.block.as_mut() {
            block.content.push_str(text);
            return Ok(());
        }
        if entity {
            self.flush_pending();
            self.spans.push(Span {
                text: text.to_string(),
                style: self.style,
                source_column: column,
            });
            return Ok(());
        }
        if self.pending.is_empty() {
            self.pending_column = column;
        }
        self.pending.push_str(text);
        Ok(())
    }

    fn flush_pending(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        self.spans.push(Span {
            text: std::mem::take(&mut self.pending),
            style: self.style,
            source_column: self.pending_column,
        });
    }

    // Tags

    /// Rejects a tag by name that the server draws into a raster rather than sends as printer
    /// commands, before the tag table has a chance to report it as merely unknown.
    fn require_not_server_tag(&self, name: &str, column: usize) -> Result<(), MarkupError> {
        let lowered = name.to_lowercase();
        if !SERVER_TAGS.contains(&lowered.as_str()) {
            return Ok(());
        }
        let reason = if SERVER_LAID_OUT.contains(&lowered.as_str()) {
            format!(
                "<{name}> is laid out by the server, which counts its markers and sets its entries; the console prints text only"
            )
        } else {
            format!("<{name}> is drawn by the server into a raster; the console prints text only")
        };
        Err(self.fail(error::SERVER_RENDERED, column, name, reason))
    }

    /// Opens a tag, in the order the panel's tree does: its name, then whether it may appear here
    /// at all, then its attributes, then its own rules.
    fn open_tag(
        &mut self,
        name: &str,
        raw: &[attributes::RawAttribute],
        column: usize,
    ) -> Result<(), MarkupError> {
        self.require_not_server_tag(name, column)?;

        let Some(tag) = Tag::by_name(name) else {
            return Err(self.fail(
                error::UNKNOWN_TAG,
                column,
                name,
                format!("Unknown tag '{name}'; write &lt; for a literal '<'"),
            ));
        };

        if self.block.is_some() {
            return Err(self.inside_block(tag, column));
        }

        let attributes =
            attributes::read(tag.tag_name(), raw, &tag.attributes(), self.line, column)?;

        // Void, but not a directive: a fill is a position in the text rather than a printer
        // action, so it never reaches append_directive.
        if tag == Tag::Fill {
            return self.append_fill(&attributes, column);
        }

        if tag.kind() == Kind::Void {
            return self.append_directive(tag, &attributes, column);
        }

        self.flush_pending();

        if tag == Tag::Align {
            return self.open_align(&attributes, column);
        }

        if tag == Tag::Wrap || tag == Tag::Nowrap {
            return self.open_wrap(tag, column);
        }

        if tag.is_block() {
            return self.open_block(tag, &attributes, column);
        }

        self.require_inside_line_scope(column)?;
        let style_before = self.style;
        self.open.push(OpenTag {
            tag,
            column,
            style_before,
            line: self.line,
        });
        self.style = self.apply_style(tag, &attributes, column)?;
        Ok(())
    }

    fn close_tag(&mut self, name: &str, column: usize) -> Result<(), MarkupError> {
        self.require_not_server_tag(name, column)?;

        let Some(tag) = Tag::by_name(name) else {
            return Err(self.fail(
                error::UNKNOWN_TAG,
                column,
                name,
                format!("Unknown tag '{name}'"),
            ));
        };

        if let Some(block) = &self.block
            && block.tag != tag
        {
            return Err(self.inside_block(tag, column));
        }

        if tag.kind() == Kind::Void {
            return Err(self.fail(
                error::UNEXPECTED_CLOSE_TAG,
                column,
                tag.tag_name(),
                format!("<{}> stands alone and cannot be closed", tag.tag_name()),
            ));
        }

        self.flush_pending();

        if tag == Tag::Align {
            return self.close_align(column);
        }

        if tag == Tag::Wrap || tag == Tag::Nowrap {
            return self.close_wrap(tag, column);
        }

        let matches = self.open.last().is_some_and(|current| current.tag == tag);
        if !matches {
            let expected = match self.open.last() {
                None => "no tag is open".to_string(),
                Some(current) => format!("expected </{}>", current.tag.tag_name()),
            };
            return Err(self.fail(
                error::UNEXPECTED_CLOSE_TAG,
                column,
                tag.tag_name(),
                format!("</{}> does not match: {expected}", tag.tag_name()),
            ));
        }

        let closed = self.open.pop().expect("a matching tag is open");
        self.style = closed.style_before;

        if let Some(block) = self.block.take() {
            self.close_block(block)?;
        }
        Ok(())
    }

    /// Applies a tag's effect to the current style.
    fn apply_style(
        &self,
        tag: Tag,
        attributes: &Attributes,
        column: usize,
    ) -> Result<SpanStyle, MarkupError> {
        match tag {
            Tag::Bold => Ok(self.style.with_bold(true)),
            Tag::Invert => Ok(self.style.with_invert(true)),
            Tag::Underline => self
                .style
                .with_underline(attributes.integer("weight", 1) as i64)
                .map_err(|e| self.model_refusal(e, column, "weight")),
            Tag::Size => self.apply_size(attributes, column),
            Tag::Text => self.apply_text(attributes),
            _ => unreachable!("tag {} does not carry a span style", tag.tag_name()),
        }
    }

    fn apply_size(&self, attributes: &Attributes, column: usize) -> Result<SpanStyle, MarkupError> {
        if !attributes.has("width") && !attributes.has("height") {
            return Err(self.fail(
                error::INVALID_ATTRIBUTE,
                column,
                "width",
                "<size> needs width or height, or both",
            ));
        }
        self.style
            .with_size(
                attributes.integer("width", 1) as i64,
                attributes.integer("height", 1) as i64,
            )
            .map_err(|e| self.model_refusal(e, column, "size"))
    }

    /// Selects one of the printer's two faces.
    ///
    /// A letter is a built-in face and takes no size. Anything else must look like a stored
    /// font's name, and is refused as server-rendered rather than as unknown so the caller learns
    /// which side to send the job to.
    fn apply_text(&self, attributes: &Attributes) -> Result<SpanStyle, MarkupError> {
        let font = attributes.string("font").unwrap_or("");
        let built_in = if font.eq_ignore_ascii_case("a") {
            Some(Font::A)
        } else if font.eq_ignore_ascii_case("b") {
            Some(Font::B)
        } else {
            None
        };

        if let Some(built_in) = built_in {
            if attributes.has("size") {
                return Err(self.fail(
                    error::INVALID_ATTRIBUTE,
                    attributes.column("size"),
                    "size",
                    "<text> size applies to a stored font, not to the printer's own",
                ));
            }
            // The server draws the printer's own faces inside a block, where room around them
            // means something. This console has no blocks, so here it is always refused.
            if let Some(name) = Tag::Text.spacing_written(attributes) {
                return Err(self.fail(
                    error::INVALID_ATTRIBUTE,
                    attributes.column(name),
                    name,
                    format!(
                        "<text> {name} applies to a stored font, or to the printer's own inside a block, where it is drawn"
                    ),
                ));
            }
            return Ok(self.style.with_font(built_in));
        }

        if !is_font_name(font) {
            return Err(self.fail(
                error::INVALID_ATTRIBUTE,
                attributes.column("font"),
                "font",
                format!("<text> font '{font}' is not a built-in font or a font name"),
            ));
        }

        Err(self.fail(
            error::SERVER_RENDERED,
            attributes.column("font"),
            "text",
            "<text font=name> uses a stored font the server renders; the console has a and b",
        ))
    }

    // Alignment

    fn open_align(&mut self, attributes: &Attributes, column: usize) -> Result<(), MarkupError> {
        if self.align_seen {
            return Err(self.fail(
                error::INVALID_ALIGN_SCOPE,
                column,
                "align",
                "Only one <align> is allowed per line",
            ));
        }
        self.require_line_owner_can_open("align", error::INVALID_ALIGN_SCOPE, column)?;

        self.align = attributes
            .string("to")
            .and_then(Align::parse_wire)
            .expect("the reader checked the alignment");
        self.align_seen = true;
        self.open.push(OpenTag {
            tag: Tag::Align,
            column,
            style_before: self.style,
            line: self.line,
        });
        Ok(())
    }

    fn close_align(&mut self, column: usize) -> Result<(), MarkupError> {
        if self
            .open
            .last()
            .is_none_or(|current| current.tag != Tag::Align)
        {
            return Err(self.fail(
                error::UNEXPECTED_CLOSE_TAG,
                column,
                "align",
                "</align> does not match any open <align>",
            ));
        }
        let closed = self.open.pop().expect("an align is open");
        self.style = closed.style_before;
        self.closed_owner = Some(ClosedOwner {
            name: "align",
            error: error::INVALID_ALIGN_SCOPE,
        });
        self.align_seen = false;
        self.pending_align_reset = true;
        Ok(())
    }

    // Wrapping

    /// Opens `<wrap>` or `<nowrap>`.
    ///
    /// Both occupy one slot: a line either wraps or it does not, so writing both is a
    /// contradiction rather than a refinement.
    fn open_wrap(&mut self, tag: Tag, column: usize) -> Result<(), MarkupError> {
        if self.wrap_seen {
            return Err(self.fail(
                error::INVALID_WRAP_SCOPE,
                column,
                tag.tag_name(),
                "Only one <wrap> or <nowrap> is allowed per line",
            ));
        }
        self.require_line_owner_can_open(tag.tag_name(), error::INVALID_WRAP_SCOPE, column)?;

        self.wrap = Some(tag == Tag::Wrap);
        self.wrap_seen = true;
        self.open.push(OpenTag {
            tag,
            column,
            style_before: self.style,
            line: self.line,
        });
        Ok(())
    }

    fn close_wrap(&mut self, tag: Tag, column: usize) -> Result<(), MarkupError> {
        if self.open.last().is_none_or(|current| current.tag != tag) {
            let name = tag.tag_name();
            return Err(self.fail(
                error::UNEXPECTED_CLOSE_TAG,
                column,
                name,
                format!("</{name}> does not match any open <{name}>"),
            ));
        }
        let closed = self.open.pop().expect("a wrap tag is open");
        self.style = closed.style_before;
        self.closed_owner = Some(ClosedOwner {
            name: tag.tag_name(),
            error: error::INVALID_WRAP_SCOPE,
        });
        self.wrap_seen = false;
        self.pending_wrap_reset = true;
        Ok(())
    }

    /// Rejects content appearing after a line-owning tag has closed.
    ///
    /// Alignment and wrapping both apply to a whole printed line, so text outside the tag would
    /// silently inherit a property the author did not write.
    fn require_inside_line_scope(&self, column: usize) -> Result<(), MarkupError> {
        if let Some(closed) = &self.closed_owner {
            return Err(self.fail(
                closed.error,
                column,
                closed.name,
                format!(
                    "<{0}> must enclose the whole line, so nothing may follow </{0}>",
                    closed.name
                ),
            ));
        }
        Ok(())
    }

    /// Rejects a line-owning tag that cannot legally open here.
    ///
    /// Another line-owning tag may already be open, in either order, but text or a directive
    /// before it means the tag does not own the line. So does opening inside a styling tag:
    /// styling adds nothing to the spans or directives until it closes, so without this check
    /// `<bold><nowrap>` would slip past undetected.
    ///
    /// Unlike `require_inside_line_scope`, a tag already closed on this same line is reported
    /// under the tag being opened rather than the one that closed. In
    /// `<wrap>x</wrap><nowrap>` it is `nowrap` that is named, which is the one thing a caller
    /// reading the error can still do something about.
    fn require_line_owner_can_open(
        &self,
        name: &str,
        code: &'static str,
        column: usize,
    ) -> Result<(), MarkupError> {
        if let Some(closed) = &self.closed_owner {
            return Err(self.fail(
                code,
                column,
                name,
                format!(
                    "<{0}> must enclose the whole line, so nothing may follow </{0}>",
                    closed.name
                ),
            ));
        }
        let preceded_by_content = !self.spans.is_empty() || !self.directives.is_empty();
        let nested_inside_styling = self.open.iter().any(|entry| !is_line_owning_tag(entry.tag));
        if preceded_by_content || nested_inside_styling {
            return Err(self.fail(
                code,
                column,
                name,
                format!("<{name}> must enclose the whole line, so nothing may precede it"),
            ));
        }
        Ok(())
    }

    // Blocks

    /// Opens `<qr>`, `<barcode>`, `<pdf417>` or `<image>`.
    ///
    /// Pushed onto the same tag stack as any other paired tag, so an unclosed block is reported by
    /// the same check that catches an unclosed `<bold>`. What differs is the parallel `block`
    /// field: while it is set the scanner writes into the block's content instead of into a span.
    ///
    /// Its attributes are resolved here rather than when the block closes, so a bad one is refused
    /// at the position it was written and before the rest of the element has been scanned.
    fn open_block(
        &mut self,
        tag: Tag,
        attributes: &Attributes,
        column: usize,
    ) -> Result<(), MarkupError> {
        self.require_inside_line_scope(column)?;

        let value = match tag {
            Tag::Qr => attributes.integer("size", DEFAULT_QR_MODULE_SIZE),
            Tag::Pdf417 => attributes.integer("level", DEFAULT_PDF417_ERROR_LEVEL),
            Tag::Image => attributes.integer("width", DEFAULT_IMAGE_WIDTH_PERCENT),
            Tag::Barcode => 0,
            _ => unreachable!("tag {} is not a block", tag.tag_name()),
        };

        let system = if tag == Tag::Barcode {
            attributes
                .string("type")
                .and_then(BarcodeSystem::parse_wire)
        } else {
            None
        };

        self.open.push(OpenTag {
            tag,
            column,
            style_before: self.style,
            line: self.line,
        });
        self.block = Some(OpenBlock {
            tag,
            column,
            value,
            system,
            spacing: spacing_of(tag, attributes),
            content: String::new(),
            line: self.line,
        });
        Ok(())
    }

    /// Closes a block, turning the content it captured into a directive.
    ///
    /// Validation happens here, where the whole payload is finally known, and reports the opening
    /// tag's column: the content runs to the end of the block, so the tag that says how it will be
    /// encoded is the more useful thing to point a caller at.
    ///
    /// What is checked is only what can be checked without an encoder: that there is content, and
    /// that a symbol's content is ASCII. A symbology's own alphabet is left to the renderer's
    /// encoder, so the rule is not written out twice and left to drift.
    ///
    /// The content is stripped before it is checked. A block may span several lines, and a line
    /// other than its first is written at column one on the page. That indentation has nothing to
    /// do with the payload and would otherwise become leading whitespace in a QR code or the name
    /// of an image.
    fn close_block(&mut self, finished: OpenBlock) -> Result<(), MarkupError> {
        let content = strip_padding(&finished.content).to_string();
        let tag = finished.tag;
        let column = finished.column;

        if content.is_empty() {
            return Err(match tag {
                Tag::Qr => self.symbol_error(&finished, "QR code content must not be empty"),
                Tag::Pdf417 => self.symbol_error(&finished, "PDF417 content must not be empty"),
                Tag::Image => {
                    self.argument_error(&finished, "must enclose the name of a stored image")
                }
                _ => self.argument_error(&finished, "must enclose the content to encode"),
            });
        }

        let directive = match tag {
            Tag::Qr => {
                self.require_symbol_ascii(&finished, "QR code", &content)?;
                Directive::qr(content, finished.value as i64)
                    .map_err(|e| self.model_refusal_at(&finished, e))?
            }
            Tag::Pdf417 => {
                self.require_symbol_ascii(&finished, "PDF417", &content)?;
                Directive::pdf417(content, finished.value as i64, PDF417_DATA_COLUMNS)
                    .map_err(|e| self.model_refusal_at(&finished, e))?
            }
            Tag::Barcode => {
                let system = finished.system.expect("a barcode carries its symbology");
                Directive::barcode(system, content)
                    .map_err(|e| self.model_refusal_at(&finished, e))?
            }
            Tag::Image => {
                if content.starts_with("data:") {
                    return Err(self.fail_at(
                        error::SERVER_RENDERED,
                        finished.line,
                        column,
                        tag.tag_name(),
                        "<image> data is decoded by the server; the console prints stored images by name",
                    ));
                }
                self.synced_image(&finished, &content)?
            }
            _ => unreachable!("tag {} is not a block", tag.tag_name()),
        };

        // A symbol or an image is a block of dots the printer places by itself, so it claims the
        // printed line it is placed on. The server can place an image beside text because it
        // draws that line as one raster. This renderer sends text as character codes and an image
        // as its own raster command, and ESC/POS gives no way to interleave the two on one line.
        self.claim_line(
            tag.tag_name(),
            finished.line,
            column,
            error::INVALID_BLOCK_SCOPE,
        );
        self.directives
            .push(directive.with_spacing(finished.spacing));
        Ok(())
    }

    fn model_refusal_at(&self, finished: &OpenBlock, refusal: ModelError) -> MarkupError {
        self.fail_at(
            error::INVALID_TAG_ARGUMENT,
            finished.line,
            finished.column,
            finished.tag.tag_name(),
            refusal.message(),
        )
    }

    /// Finds the dots for a named image, or explains that this agent does not hold them.
    ///
    /// The refusal is a markup error rather than a fault because it is genuinely about the line:
    /// the name may be wrong, or the image may be one the server has not synced yet. Either way
    /// the caller can see which tag, and at which column.
    fn synced_image(&self, finished: &OpenBlock, name: &str) -> Result<Directive, MarkupError> {
        let width_percent = finished.value;
        match self.images.resolve(name, width_percent as u8) {
            Some(image) => Ok(Directive::image(image)),
            None => Err(self.argument_error(
                finished,
                &format!(
                    "cannot print '{name}' at {width_percent}% of the paper: this agent holds no such image at that width. Only images the server has synced can be printed from here, at the width they were synced for."
                ),
            )),
        }
    }

    /// Rejects a symbol payload outside ASCII, with the panel's message.
    ///
    /// The renderer declares a symbol's length in characters and writes it as UTF-8 bytes, so
    /// anything wider encodes to more bytes than were declared and prints as a symbol that scans
    /// wrongly.
    fn require_symbol_ascii(
        &self,
        finished: &OpenBlock,
        kind: &str,
        content: &str,
    ) -> Result<(), MarkupError> {
        if !content.is_ascii() {
            return Err(self.symbol_error(
                finished,
                &format!(
                    "{kind} content must be ASCII; the agent declares the symbol's length in characters but sends it as UTF-8 bytes, so anything else prints as a symbol that scans wrongly"
                ),
            ));
        }
        Ok(())
    }

    /// A refusal of what a symbol encloses, at the tag that opened it, as the panel reports one.
    fn symbol_error(&self, finished: &OpenBlock, message: &str) -> MarkupError {
        self.fail_at(
            error::INVALID_TAG_ARGUMENT,
            finished.line,
            finished.column,
            finished.tag.tag_name(),
            message,
        )
    }

    /// The same refusal, phrased about the tag rather than about what it encodes.
    ///
    /// A block's content runs to its closing tag and may be written across several lines, so the
    /// position reported is the tag that opened it: that is where an author reading the error has
    /// to look.
    fn argument_error(&self, finished: &OpenBlock, detail: &str) -> MarkupError {
        let name = finished.tag.tag_name();
        self.fail_at(
            error::INVALID_TAG_ARGUMENT,
            finished.line,
            finished.column,
            name,
            format!("<{name}> {detail}"),
        )
    }

    /// Rejects a tag written inside an open block.
    ///
    /// A block encloses the payload of a symbology, or the name of an image, not markup, so a tag
    /// nested in one would have no effect on what is printed. Refusing says so, rather than
    /// discarding it silently.
    fn inside_block(&self, tag: Tag, column: usize) -> MarkupError {
        let block = self.block.as_ref().expect("a block is open");
        self.fail(
            error::INVALID_BLOCK_SCOPE,
            column,
            tag.tag_name(),
            format!(
                "<{}> encloses data rather than markup, so <{}> cannot appear inside it",
                block.tag.tag_name(),
                tag.tag_name()
            ),
        )
    }

    // Directives

    fn append_directive(
        &mut self,
        tag: Tag,
        attributes: &Attributes,
        column: usize,
    ) -> Result<(), MarkupError> {
        self.require_inside_line_scope(column)?;
        match tag {
            Tag::Cut => {
                let mode = if attributes.string("mode") == Some("partial") {
                    CutMode::Partial
                } else {
                    CutMode::Full
                };
                self.directives.push(Directive::cut(mode));
            }
            Tag::Feed => {
                let directive = Directive::feed(attributes.integer("lines", 1) as i64)
                    .map_err(|e| self.model_refusal(e, column, "feed"))?;
                self.directives.push(directive);
            }
            Tag::Hr => {
                // A rule the printer prints as a row of characters has no picture to put room
                // around. The server can draw one inside a block or in a stored font, and this
                // console has neither.
                if let Some(name) = Tag::Hr.spacing_written(attributes) {
                    return Err(self.fail(
                        error::INVALID_ATTRIBUTE,
                        attributes.column(name),
                        name,
                        format!("<hr> {name} applies to a rule drawn inside a block or in a stored font, not to one the printer prints on its own line"),
                    ));
                }
                self.claim_line("hr", self.line, column, error::INVALID_RULE_SCOPE);
                // The reader has already refused anything but one character, the same as for
                // `<fill>`.
                let character = attributes.string("char").unwrap_or(RULE_CHARACTER);
                let directive = Directive::rule(character.to_string())
                    .map_err(|e| self.model_refusal(e, column, "hr"))?;
                self.directives.push(directive);
            }
            _ => unreachable!("tag {} is not a directive", tag.tag_name()),
        }
        Ok(())
    }

    /// Records a pad, to be expanded when the column count is known.
    ///
    /// Flushing pending text first is load-bearing: that text has not become a span yet, so
    /// without it `Coffee<fill>2.50` would record no spans before the pad and pad the wrong side
    /// of the word.
    fn append_fill(&mut self, attributes: &Attributes, column: usize) -> Result<(), MarkupError> {
        self.require_inside_line_scope(column)?;

        let character = attributes.string("char").unwrap_or(" ").to_string();

        self.flush_pending();
        let fill = Fill::new(self.spans.len(), character, self.style, column)
            .map_err(|e| self.model_refusal(e, column, "fill"))?;
        self.fills.push(fill);
        Ok(())
    }

    /// Records a directive that must be the only thing printed on its line.
    ///
    /// The position is the tag's own, passed in rather than read from the parser: a symbol may be
    /// written across several lines, and the line it claims is the one its opening tag stands on.
    fn claim_line(&mut self, name: &'static str, line: usize, column: usize, error: &'static str) {
        if self.sole_occupant.is_none() {
            self.sole_occupant = Some(SoleOccupant {
                name,
                column,
                error,
                line,
            });
        }
    }

    /// Rejects a rule, a symbol or an image sharing its element with anything else.
    ///
    /// A rule expands to the full paper width, and a symbol or an image is a block of dots several
    /// lines tall, so either combined with text would overflow its line by construction rather
    /// than by accident. Every directive this parser can produce costs paper, so none is exempt.
    fn verify_block_scope(&self) -> Result<(), MarkupError> {
        let Some(occupant) = &self.sole_occupant else {
            return Ok(());
        };
        // Fills count towards sharing even though they produce no span yet. Otherwise
        // `<hr><fill char=.>` would print a line of dots, feed, and then the rule: one element,
        // two lines of paper.
        if self.spans.is_empty() && self.fills.is_empty() && self.directives.len() == 1 {
            return Ok(());
        }
        Err(self.fail_at(
            occupant.error,
            occupant.line,
            occupant.column,
            occupant.name,
            format!(
                "<{}> takes a whole line and must be alone on its line",
                occupant.name
            ),
        ))
    }
}

/// Whether a break only lays a scope out over several lines rather than ending a printed line.
///
/// A scope opened at the end of its line is followed by the newline ending that line, and one
/// closed at the start of its line is preceded by another. Neither is content: the author wrote
/// them to be read, and printing them puts blank lines on the paper nobody asked for, so the same
/// markup laid out over several lines prints what the one-line form prints. One break goes at each
/// end, so a blank line written deliberately still prints.
fn lays_out_a_scope(tokens: &[MarkupToken], at: usize) -> bool {
    let is_line_scope =
        |name: &str| Tag::by_name(name).is_some_and(|tag| LINE_SCOPES.contains(&tag));
    if at > 0
        && let MarkupToken::Open { name, .. } = &tokens[at - 1]
        && is_line_scope(name)
    {
        return true;
    }
    if let Some(MarkupToken::Close { name, .. }) = tokens.get(at + 1) {
        return is_line_scope(name);
    }
    false
}

/// Whether a tag applies to a whole printed line, as opposed to styling a run of text.
/// `<align>`, `<wrap>` and `<nowrap>` may nest each other in any order. Nesting one inside a
/// styling tag is not "enclosing the whole line" and is refused.
fn is_line_owning_tag(tag: Tag) -> bool {
    matches!(tag, Tag::Align | Tag::Wrap | Tag::Nowrap)
}

/// What a stored font's name may look like: a lowercase letter or digit, then letters, digits,
/// underscores and hyphens. Matches the naming rule the panel applies to fonts.
fn is_font_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let starts_well = bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    starts_well
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Trims a block's padding from both ends: whitespace other than the no-break spaces and the
/// next-line character, and the four information separators. `str::trim` differs on both counts,
/// so it would change the payload of a block that starts or ends with one of them.
fn strip_padding(text: &str) -> &str {
    text.trim_matches(|c: char| {
        let separator = ('\u{1c}'..='\u{1f}').contains(&c);
        let kept = matches!(c, '\u{85}' | '\u{a0}' | '\u{2007}' | '\u{202f}');
        separator || (c.is_whitespace() && !kept)
    })
}

/// The room a block's tag asks for, as the renderer feeds and insets it.
///
/// A side is its margin and its pad added, since none of these blocks has a border to pad inside of.
/// A negative side is no room: the printer draws a symbol itself, and an image here is a raster
/// synced whole, so neither has a blank edge this side could trim. A side nothing set keeps the
/// renderer's default.
///
/// An image's left and right are left out. This agent holds an image only at a share of the whole
/// paper it was synced for, so it cannot print one at a share of a narrower area, and narrowing the
/// area around a raster sized for the paper would cut it off.
fn spacing_of(tag: Tag, attributes: &Attributes) -> Spacing {
    let margin = sides(attributes, MARGIN);
    let pad = sides(attributes, PAD);
    let side = |index: usize| match (margin[index], pad[index]) {
        (None, None) => None,
        (m, p) => Some(m.unwrap_or(0) + p.unwrap_or(0)),
    };
    let room = |value: Option<i32>| value.map_or(0, |dots| dots.max(0) as u16);
    let (left, right) = if tag == Tag::Image {
        (0, 0)
    } else {
        (room(side(3)), room(side(1)))
    };
    Spacing {
        before: room(side(0)),
        after: side(2).map(|dots| dots.max(0) as u16),
        left,
        right,
    }
}

/// The sides one of `margin` and `pad` sets: the shorthand first, then each side written on its
/// own over it, whatever order the two were written in.
fn sides(attributes: &Attributes, spacing: tag::Spacing) -> [Option<i32>; 4] {
    let all: Option<Vec<i32>> = attributes.string(spacing.name).map(|value| {
        value
            .split(',')
            .map(|dots| {
                dots.parse()
                    .expect("the reader kept all four sides as numbers")
            })
            .collect()
    });
    let mut found = [None; 4];
    for (index, name) in spacing.sides.iter().enumerate() {
        found[index] = if attributes.has(name) {
            Some(attributes.integer(name, 0))
        } else {
            all.as_ref().map(|values| values[index])
        };
    }
    found
}
