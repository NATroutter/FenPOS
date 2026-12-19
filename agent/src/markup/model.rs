//! The print-line model every parser, wrapper and renderer works on.
//!
//! Each constructor that guards an invariant returns a `ModelError` carrying the same message the
//! server gives for that mistake, so errors read the same on both sides of the link.

use std::fmt;
use std::sync::Arc;

use crate::enums::{Align, BarcodeSystem, CutMode, Font};
use crate::util::utf16;

/// Widest image accepted, in dots.
pub const MAX_WIDTH_DOTS: u32 = 4_096;

/// Tallest image accepted, in dots: what the raster command declares in its two height bytes.
pub const MAX_HEIGHT_DOTS: u32 = 65_535;

/// A model value that broke one of its own limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelError {
    message: String,
}

impl ModelError {
    fn new(message: impl Into<String>) -> Self {
        ModelError {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ModelError {}

/// The complete visual style of a run of characters, with every markup tag already resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpanStyle {
    bold: bool,
    underline: u8,
    invert: bool,
    width_mult: u8,
    height_mult: u8,
    font: Font,
}

impl SpanStyle {
    /// Unstyled text: the state a line starts and ends in.
    pub const PLAIN: SpanStyle = SpanStyle {
        bold: false,
        underline: 0,
        invert: false,
        width_mult: 1,
        height_mult: 1,
        font: Font::A,
    };

    /// Builds a style, checking every range.
    pub fn new(
        bold: bool,
        underline: i64,
        invert: bool,
        width_mult: i64,
        height_mult: i64,
        font: Font,
    ) -> Result<SpanStyle, ModelError> {
        if !(0..=2).contains(&underline) {
            return Err(ModelError::new(format!(
                "underline must be 0..2, got {underline}"
            )));
        }
        if !(1..=8).contains(&width_mult) {
            return Err(ModelError::new(format!(
                "widthMult must be 1..8, got {width_mult}"
            )));
        }
        if !(1..=8).contains(&height_mult) {
            return Err(ModelError::new(format!(
                "heightMult must be 1..8, got {height_mult}"
            )));
        }
        Ok(SpanStyle {
            bold,
            underline: underline as u8,
            invert,
            width_mult: width_mult as u8,
            height_mult: height_mult as u8,
            font,
        })
    }

    pub fn bold(&self) -> bool {
        self.bold
    }

    pub fn underline(&self) -> u8 {
        self.underline
    }

    pub fn invert(&self) -> bool {
        self.invert
    }

    pub fn width_mult(&self) -> u8 {
        self.width_mult
    }

    pub fn height_mult(&self) -> u8 {
        self.height_mult
    }

    pub fn font(&self) -> Font {
        self.font
    }

    /// A copy with emphasis set.
    pub fn with_bold(self, value: bool) -> SpanStyle {
        SpanStyle {
            bold: value,
            ..self
        }
    }

    /// A copy with the given underline thickness.
    pub fn with_underline(self, thickness: i64) -> Result<SpanStyle, ModelError> {
        SpanStyle::new(
            self.bold,
            thickness,
            self.invert,
            self.width_mult as i64,
            self.height_mult as i64,
            self.font,
        )
    }

    /// A copy with inversion set.
    pub fn with_invert(self, value: bool) -> SpanStyle {
        SpanStyle {
            invert: value,
            ..self
        }
    }

    /// A copy with the given character multipliers.
    pub fn with_size(self, width: i64, height: i64) -> Result<SpanStyle, ModelError> {
        SpanStyle::new(
            self.bold,
            self.underline as i64,
            self.invert,
            width,
            height,
            self.font,
        )
    }

    /// A copy using the given font.
    pub fn with_font(self, value: Font) -> SpanStyle {
        SpanStyle {
            font: value,
            ..self
        }
    }
}

/// A run of characters sharing one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: SpanStyle,
    /// 1-based column in the original element where `text` begins.
    pub source_column: usize,
}

impl Span {
    /// The 1-based source column of the character at `offset` UTF-16 units into the text.
    ///
    /// Exact only while the span is as the parser produced it. After wrapping has split
    /// spans the value is approximate, which is acceptable because every error that
    /// reports a column is raised before wrapping runs.
    pub fn column_at(&self, offset: usize) -> usize {
        self.source_column + offset
    }

    /// The printed width in character columns: double-width text takes two per character.
    pub fn columns(&self) -> usize {
        utf16::len(&self.text) * self.style.width_mult() as usize
    }

    /// A copy carrying different text, keeping style and provenance.
    pub fn with_text(&self, replacement: String) -> Span {
        Span {
            text: replacement,
            style: self.style,
            source_column: self.source_column,
        }
    }
}

/// A pad, waiting for the column count that decides how wide it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fill {
    after_spans: usize,
    character: String,
    style: SpanStyle,
    source_column: usize,
}

impl Fill {
    /// Builds a fill. `character` must be exactly one code point.
    pub fn new(
        after_spans: usize,
        character: String,
        style: SpanStyle,
        source_column: usize,
    ) -> Result<Fill, ModelError> {
        if character.chars().count() != 1 {
            return Err(ModelError::new("character must be exactly one code point"));
        }
        Ok(Fill {
            after_spans,
            character,
            style,
            source_column,
        })
    }

    /// How many spans precede it.
    pub fn after_spans(&self) -> usize {
        self.after_spans
    }

    /// The character to repeat, as exactly one code point.
    pub fn character(&self) -> &str {
        &self.character
    }

    pub fn style(&self) -> SpanStyle {
        self.style
    }

    /// 1-based column in the original element where the tag was written.
    pub fn source_column(&self) -> usize {
        self.source_column
    }

    /// A copy carrying a different character, keeping position and style.
    pub fn with_character(&self, replacement: String) -> Result<Fill, ModelError> {
        Fill::new(
            self.after_spans,
            replacement,
            self.style,
            self.source_column,
        )
    }

    /// A copy sitting after a different number of spans, keeping everything else.
    pub fn with_after_spans(&self, replacement: usize) -> Fill {
        Fill {
            after_spans: replacement,
            ..self.clone()
        }
    }
}

/// A picture already reduced to dots: one bit per dot, most significant bit first, each
/// row padded to a whole byte, a set bit meaning ink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    width_dots: u16,
    height_dots: u16,
    packed: Arc<[u8]>,
}

impl Image {
    pub fn new(
        width_dots: u32,
        height_dots: u32,
        packed: impl Into<Arc<[u8]>>,
    ) -> Result<Image, ModelError> {
        if width_dots < 1 || height_dots < 1 {
            return Err(ModelError::new(format!(
                "an image must have dots, not {width_dots}x{height_dots}"
            )));
        }
        if width_dots > MAX_WIDTH_DOTS || height_dots > MAX_HEIGHT_DOTS {
            return Err(ModelError::new(format!(
                "an image may be at most {MAX_WIDTH_DOTS}x{MAX_HEIGHT_DOTS} dots, not {width_dots}x{height_dots}"
            )));
        }
        let packed: Arc<[u8]> = packed.into();
        let expected = (width_dots as usize).div_ceil(8) * height_dots as usize;
        if packed.len() != expected {
            return Err(ModelError::new(format!(
                "a {width_dots}x{height_dots} image is {expected} bytes of dots, got {}",
                packed.len()
            )));
        }
        Ok(Image {
            width_dots: width_dots as u16,
            height_dots: height_dots as u16,
            packed,
        })
    }

    pub fn width_dots(&self) -> u16 {
        self.width_dots
    }

    pub fn height_dots(&self) -> u16 {
        self.height_dots
    }

    pub fn packed(&self) -> &[u8] {
        &self.packed
    }
}

/// A printer action attached to a line rather than a piece of styled text.
///
/// Build the kinds that carry limits through the constructors, which enforce them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Directive {
    Feed(u8),
    Cut(CutMode),
    Rule(String),
    Qr {
        content: String,
        size: u8,
        spacing: Spacing,
    },
    Barcode {
        system: BarcodeSystem,
        content: String,
        spacing: Spacing,
    },
    Pdf417 {
        content: String,
        error_level: u8,
        columns: u8,
        spacing: Spacing,
    },
    Drawer(u8),
    Image {
        image: Image,
        spacing: Spacing,
    },
}

/// The room around a block, in dots.
///
/// The feeds are wider than one `ESC J` can carry so that the renderer, not every caller, is
/// what splits a long advance into several.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spacing {
    /// Fed before the block.
    pub before: u16,
    /// Fed after the block. `None` keeps the default: an image or a barcode is fed on to the
    /// next whole line, a QR code or a PDF417 is fed nothing.
    pub after: Option<u16>,
    /// Taken off the left of the print area while the block prints.
    pub left: u16,
    /// Taken off the right of the print area while the block prints.
    pub right: u16,
}

impl Spacing {
    pub const DEFAULT: Spacing = Spacing {
        before: 0,
        after: None,
        left: 0,
        right: 0,
    };

    /// Whether the print area is narrowed at all.
    pub fn insets(&self) -> bool {
        self.left > 0 || self.right > 0
    }
}

fn require_content(content: &str, what: &str) -> Result<(), ModelError> {
    if content.is_empty() {
        return Err(ModelError::new(format!("{what} content must not be empty")));
    }
    Ok(())
}

impl Directive {
    pub fn feed(lines: i64) -> Result<Directive, ModelError> {
        if !(1..=255).contains(&lines) {
            return Err(ModelError::new(format!(
                "feed lines must be 1..255, got {lines}"
            )));
        }
        Ok(Directive::Feed(lines as u8))
    }

    pub fn cut(mode: CutMode) -> Directive {
        Directive::Cut(mode)
    }

    pub fn rule(character: String) -> Result<Directive, ModelError> {
        if character.is_empty() {
            return Err(ModelError::new("rule character must not be empty"));
        }
        Ok(Directive::Rule(character))
    }

    pub fn qr(content: String, size: i64) -> Result<Directive, ModelError> {
        require_content(&content, "QR")?;
        if !(1..=16).contains(&size) {
            return Err(ModelError::new(format!(
                "QR module size must be 1..16, got {size}"
            )));
        }
        Ok(Directive::Qr {
            content,
            size: size as u8,
            spacing: Spacing::DEFAULT,
        })
    }

    pub fn barcode(system: BarcodeSystem, content: String) -> Result<Directive, ModelError> {
        require_content(&content, "barcode")?;
        Ok(Directive::Barcode {
            system,
            content,
            spacing: Spacing::DEFAULT,
        })
    }

    pub fn pdf417(
        content: String,
        error_level: i64,
        columns: i64,
    ) -> Result<Directive, ModelError> {
        require_content(&content, "PDF417")?;
        if !(0..=8).contains(&error_level) {
            return Err(ModelError::new(format!(
                "PDF417 error level must be 0..8, got {error_level}"
            )));
        }
        if !(1..=30).contains(&columns) {
            return Err(ModelError::new(format!(
                "PDF417 column count must be 1..30, got {columns}"
            )));
        }
        Ok(Directive::Pdf417 {
            content,
            error_level: error_level as u8,
            columns: columns as u8,
            spacing: Spacing::DEFAULT,
        })
    }

    pub fn drawer(pin: i64) -> Result<Directive, ModelError> {
        if pin != 2 && pin != 5 {
            return Err(ModelError::new(format!(
                "drawer pin must be 2 or 5, got {pin}"
            )));
        }
        Ok(Directive::Drawer(pin as u8))
    }

    pub fn image(image: Image) -> Directive {
        Directive::Image {
            image,
            spacing: Spacing::DEFAULT,
        }
    }

    /// The same directive with `spacing` around it. A directive that is not a block has no room
    /// around it to set and comes back unchanged.
    pub fn with_spacing(self, spacing: Spacing) -> Directive {
        match self {
            Directive::Qr { content, size, .. } => Directive::Qr {
                content,
                size,
                spacing,
            },
            Directive::Barcode {
                system, content, ..
            } => Directive::Barcode {
                system,
                content,
                spacing,
            },
            Directive::Pdf417 {
                content,
                error_level,
                columns,
                ..
            } => Directive::Pdf417 {
                content,
                error_level,
                columns,
                spacing,
            },
            Directive::Image { image, .. } => Directive::Image { image, spacing },
            other => other,
        }
    }
}

/// One printed line: styled text plus any printer actions attached to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub align: Align,
    /// Whether this line is broken to the paper width. `None` defers to the device setting.
    pub wrap: Option<bool>,
    pub spans: Vec<Span>,
    pub fills: Vec<Fill>,
    pub directives: Vec<Directive>,
}

impl Line {
    /// An empty left-aligned line, which prints as a blank line feed.
    pub fn empty() -> Line {
        Line {
            align: Align::Left,
            wrap: None,
            spans: Vec::new(),
            fills: Vec::new(),
            directives: Vec::new(),
        }
    }

    /// Whether this line carries only printer actions and so must not emit a line feed.
    pub fn is_directive_only(&self) -> bool {
        self.spans.is_empty() && !self.directives.is_empty()
    }

    /// The printed width of the text on this line, in character columns.
    pub fn columns(&self) -> usize {
        self.spans.iter().map(Span::columns).sum()
    }

    /// The visible text with all styling discarded, for logging and diagnostics.
    pub fn plain_text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
}
