//! Turns wrapped lines into the ESC/POS byte stream a receipt printer consumes.
//!
//! The output is pinned byte for byte by the golden fixtures, quirks included, so printers in the
//! field keep receiving exactly the bytes they were set up against. A length field that does not
//! fit its bytes refuses the job instead of wrapping, because a wrapped length leaves the printer
//! reading the rest of the job as symbol data.

use std::fmt;

use super::barcode;
use super::codepage;
use crate::enums::{Align, BarcodeSystem, Codepage, CutMode, Font, Linefeed};
use crate::markup::model::{Directive, Image, Line, Spacing, SpanStyle};
use crate::util::utf16;

const ESC: u8 = 0x1B;
const GS: u8 = 0x1D;
const LF: u8 = 0x0A;

/// Dots the paper advances for one printed line: the 24-dot glyph cell and the spacing below it.
///
/// Sent with `ESC 3` in every style preamble rather than left to the printer's default, which
/// differs between models. Every raster and barcode is fed on to the next multiple of it, unless
/// the job states the feed after it instead, so a
/// block takes whole lines of paper the way the server charges it and the preview draws it. The
/// server states the same figure as `LINE_PITCH_DOTS` in `fenpos/lib/markup/blocks.ts`.
///
/// `ESC 3` and `ESC J` count in the printer's vertical motion unit, and 30 assumes that unit is
/// one dot, as it is on 203 dpi printers.
pub const LINE_PITCH_DOTS: u8 = 30;

/// Dots one column of font A takes across, which is what the job's column count is laid out in.
pub const DOTS_PER_COLUMN: u8 = 12;

/// Height of every barcode, set with `GS h` before it prints.
const BARCODE_HEIGHT_DOTS: u8 = 100;

/// Code 128 code set B, the full printable ASCII range, named in front of every payload.
const CODE128_SET_B: &str = "{B";

/// Longest data a `GS k` function B command can declare, its length being one byte.
const MAX_FUNCTION_B_DATA: usize = 255;

/// Longest data a `GS ( k` store command can carry: its two length bytes also count the
/// three bytes of function header that precede the data.
const MAX_STORED_SYMBOL_DATA: usize = 0xFFFF - 3;

/// A symbol encoder refused the content it was given.
///
/// This says the job asked for something no symbol of that kind can express, so it belongs
/// in front of whoever wrote the markup rather than in a bug report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolEncodingError {
    message: String,
}

impl SymbolEncodingError {
    fn new(message: impl Into<String>) -> Self {
        SymbolEncodingError {
            message: message.into(),
        }
    }

    /// Labels an encoder's refusal with what was being encoded, so the operator learns which
    /// part of the job the printer cannot take.
    fn refused(what: &str, reason: &str) -> Self {
        SymbolEncodingError::new(format!("this printer cannot encode that {what}: {reason}"))
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for SymbolEncodingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SymbolEncodingError {}

/// Renders lines, already validated, fill-resolved and wrapped, into one job's payload.
///
/// `columns` is the paper width in characters and sizes rules. Fills still present on a line
/// are not drawn: resolving them into spans is the fill resolver's job.
pub fn render(
    lines: &[Line],
    cp: Codepage,
    linefeed: Linefeed,
    columns: u16,
) -> Result<Vec<u8>, SymbolEncodingError> {
    // Initialisation, then per line its text, a style preamble allowance for each span and room
    // for the line feed and a directive, so a typical receipt is rendered without regrowing.
    let estimate = 5 + lines
        .iter()
        .map(|line| {
            let text: usize = line.spans.iter().map(|span| span.text.len()).sum();
            text + 8 * line.spans.len() + 16
        })
        .sum::<usize>();
    let mut renderer = Renderer {
        out: Vec::with_capacity(estimate),
        active: None,
        cp,
        linefeed,
        columns,
    };

    // A previous job that failed mid-print may have left the printer bold or double height.
    // ESC @ guarantees each job starts from the documented defaults.
    renderer.out.extend_from_slice(&[ESC, 0x40]);
    renderer
        .out
        .extend_from_slice(&[ESC, 0x74, cp.escpos_table()]);

    for line in lines {
        renderer.line(line)?;
    }
    Ok(renderer.out)
}

struct Renderer {
    out: Vec<u8>,
    /// The style and justification last sent, so an unchanged style is not sent again.
    /// `None` whenever something else has written printer state the cache cannot describe.
    active: Option<(SpanStyle, Align)>,
    cp: Codepage,
    linefeed: Linefeed,
    columns: u16,
}

impl Renderer {
    fn line(&mut self, line: &Line) -> Result<(), SymbolEncodingError> {
        for span in &line.spans {
            self.styled(span.style, line.align, &span.text);
        }

        // A line carrying only directives must not advance the paper: a cut should cut, not
        // print a blank line and then cut.
        if !line.is_directive_only() {
            self.out.extend_from_slice(self.linefeed.bytes());
        }

        for directive in &line.directives {
            self.directive(directive, line.align)?;
        }
        Ok(())
    }

    /// Writes text, preceded by a style preamble only when the style actually changes. On a
    /// 9600 baud link the preamble on every span would cost seconds on a long receipt.
    fn styled(&mut self, style: SpanStyle, align: Align, text: &str) {
        if self.active != Some((style, align)) {
            self.out.extend_from_slice(&preamble(style, align));
            self.active = Some((style, align));
        }
        self.out.extend_from_slice(&codepage::encode(self.cp, text));
    }

    fn directive(
        &mut self,
        directive: &Directive,
        align: Align,
    ) -> Result<(), SymbolEncodingError> {
        match directive {
            // Function B, `GS V 65 0` or `GS V 66 0`. The blade sits a few lines above the print
            // head, so a cut where the paper stands would leave the last printed lines below it
            // for the next receipt. Function B feeds them past the blade first, which makes a feed
            // written before the cut the blank paper under the receipt's last line.
            Directive::Cut(mode) => {
                let m = match mode {
                    CutMode::Full => 0x41,
                    CutMode::Partial => 0x42,
                };
                self.out.extend_from_slice(&[GS, 0x56, m, 0x00]);
            }
            Directive::Feed(lines) => {
                debug_assert!(*lines >= 1, "Directive::feed refuses a feed of no lines");
                // The feed restates the default style before advancing, whatever the line's
                // alignment, so the printer is no longer in whatever style was cached.
                self.out
                    .extend_from_slice(&preamble(SpanStyle::PLAIN, Align::Left));
                self.out.extend(std::iter::repeat_n(LF, *lines as usize));
                self.active = None;
            }
            Directive::Rule(character) => {
                let rule = character.repeat(self.columns as usize);
                self.styled(SpanStyle::PLAIN, align, &rule);
                // A bare LF whatever the device's linefeed policy.
                self.out.push(LF);
            }
            // Each symbol and the raster write their own justification and leave the printer
            // in a state the cached style no longer describes. Forgetting it costs one
            // preamble on the next span, keeping it would print that span in the wrong style.
            Directive::Qr {
                content,
                size,
                spacing,
            } => {
                self.spaced(spacing, None, |renderer| renderer.qr(content, *size, align))?;
                self.active = None;
            }
            Directive::Barcode {
                system,
                content,
                spacing,
            } => {
                self.spaced(spacing, Some(u32::from(BARCODE_HEIGHT_DOTS)), |renderer| {
                    renderer.barcode(*system, content, align)
                })?;
                self.active = None;
            }
            Directive::Pdf417 {
                content,
                error_level,
                columns,
                spacing,
            } => {
                self.spaced(spacing, None, |renderer| {
                    renderer.pdf417(content, *error_level, *columns, align)
                })?;
                self.active = None;
            }
            Directive::Image { image, spacing } => {
                self.spaced(spacing, Some(u32::from(image.height_dots())), |renderer| {
                    renderer.image(image, align);
                    Ok(())
                })?;
                self.active = None;
            }
            // The pulse is electrical and touches no style, so the cached style still holds.
            // The bytes match the panel's raw-byte catalogue: 25 units on and 250 off, in 2 ms
            // units, long enough to throw the solenoid and to let it release before another.
            Directive::Drawer(pin) => {
                let m = if *pin == 5 { 0x01 } else { 0x00 };
                self.out.extend_from_slice(&[ESC, 0x70, m, 0x19, 0xFA]);
            }
        }
        Ok(())
    }

    /// Prints a block with the room the job asked for around it.
    ///
    /// The feed before it and the narrowed print area go out first, then the block, then the
    /// feed after it, then the whole print area again. `rounded` is the height of a block that
    /// is fed on to the next whole line when the job states no feed after it, counted from the
    /// top of the feed before it so the block and its room together end on a line.
    ///
    /// The print area is narrowed with `GS L` and `GS W` rather than by moving the block,
    /// because the printer lays a QR code, a PDF417, a barcode and a raster out itself. Both
    /// commands and the `ESC a` justification that follows them act on all four alike, on every
    /// ESC/POS printer that has a print area to set. `GS W` is put back as `FF FF`, which the
    /// printer clamps to its whole printable area: that is its own default, and it holds on a
    /// printer wider than the columns the job was laid out for.
    fn spaced(
        &mut self,
        spacing: &Spacing,
        rounded: Option<u32>,
        print: impl FnOnce(&mut Renderer) -> Result<(), SymbolEncodingError>,
    ) -> Result<(), SymbolEncodingError> {
        self.advance(u32::from(spacing.before));
        if spacing.insets() {
            let paper = u32::from(self.columns) * u32::from(DOTS_PER_COLUMN);
            let [ll, lh] = spacing.left.to_le_bytes();
            // A dot at the least, so an inset wider than the paper still leaves an area to print.
            let width = paper
                .saturating_sub(u32::from(spacing.left) + u32::from(spacing.right))
                .clamp(1, u32::from(u16::MAX)) as u16;
            let [wl, wh] = width.to_le_bytes();
            self.out
                .extend_from_slice(&[GS, 0x4C, ll, lh, GS, 0x57, wl, wh]);
        }
        print(self)?;
        match (spacing.after, rounded) {
            (Some(after), _) => self.advance(u32::from(after)),
            (None, Some(height)) => self.finish_line(u32::from(spacing.before) + height),
            (None, None) => {}
        }
        if spacing.insets() {
            self.out
                .extend_from_slice(&[GS, 0x4C, 0x00, 0x00, GS, 0x57, 0xFF, 0xFF]);
        }
        Ok(())
    }

    /// Feeds `dots` without printing, as many `ESC J` as it takes since each carries one byte.
    fn advance(&mut self, dots: u32) {
        let mut rest = dots;
        while rest > 0 {
            let step = rest.min(255);
            self.out.extend_from_slice(&[ESC, 0x4A, step as u8]);
            rest -= step;
        }
    }

    /// QR model 1, error correction M.
    ///
    /// Not fed on to a whole line the way a barcode is: the symbol's height follows from the
    /// version the printer picks for the data, which this side never learns. The same holds for
    /// PDF417, whose row count the printer chooses.
    fn qr(&mut self, content: &str, size: u8, align: Align) -> Result<(), SymbolEncodingError> {
        const WHAT: &str = "QR code";
        if !(1..=16).contains(&size) {
            return Err(SymbolEncodingError::refused(
                WHAT,
                "size must be between 1 and 16",
            ));
        }
        let data = stored_symbol_data(content, WHAT)?;

        self.out
            .extend_from_slice(&[ESC, 0x61, justification(align)]);
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, 0x04, 0x00, 0x31, 0x41, 0x30, 0x00]);
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, 0x03, 0x00, 0x31, 0x43, size]);
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, 0x03, 0x00, 0x31, 0x45, 0x31]);
        self.store(0x31, data);
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, 0x03, 0x00, 0x31, 0x51, 0x30]);
        Ok(())
    }

    /// PDF417 with the printer's row count, module width 3, row height 3, standard symbol.
    ///
    /// The column count is always sent. Zero would let the firmware pick a layout while the
    /// server charged the job's line budget against its own.
    fn pdf417(
        &mut self,
        content: &str,
        error_level: u8,
        columns: u8,
        align: Align,
    ) -> Result<(), SymbolEncodingError> {
        const WHAT: &str = "PDF417 symbol";
        if columns > 30 {
            return Err(SymbolEncodingError::refused(
                WHAT,
                "numberOfColumns must be between 0 and 30",
            ));
        }
        if error_level > 8 {
            return Err(SymbolEncodingError::refused(
                WHAT,
                &format!("PDF417 error level must be 0..8, got {error_level}"),
            ));
        }
        let data = stored_symbol_data(content, WHAT)?;

        self.out
            .extend_from_slice(&[ESC, 0x61, justification(align)]);
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, 0x03, 0x00, 0x30, 0x41, columns]);
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, 0x03, 0x00, 0x30, 0x42, 0x00]);
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, 0x03, 0x00, 0x30, 0x43, 0x03]);
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, 0x03, 0x00, 0x30, 0x44, 0x03]);
        self.out.extend_from_slice(&[
            GS,
            0x28,
            0x6B,
            0x04,
            0x00,
            0x30,
            0x45,
            0x30,
            0x30 + error_level,
        ]);
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, 0x03, 0x00, 0x30, 0x46, 0x00]);
        self.store(0x30, data);
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, 0x03, 0x00, 0x30, 0x51, 0x30]);
        Ok(())
    }

    /// `GS ( k` function 80, which hands the symbol its data. `data` is already known to fit.
    fn store(&mut self, cn: u8, data: &[u8]) {
        let [pl, ph] = ((data.len() + 3) as u16).to_le_bytes();
        self.out
            .extend_from_slice(&[GS, 0x28, 0x6B, pl, ph, cn, 0x50, 0x30]);
        self.out.extend_from_slice(data);
    }

    /// Height 100 dots, module width 2, no human-readable line, its font A.
    fn barcode(
        &mut self,
        system: BarcodeSystem,
        content: &str,
        align: Align,
    ) -> Result<(), SymbolEncodingError> {
        let data = barcode_data(system, content)?;
        if !barcode::accepts(system, &data) {
            return Err(SymbolEncodingError::refused(
                &format!("{} barcode", system.wire()),
                &format!(
                    "data must match with \"{}\"",
                    barcode::published_pattern(system)
                ),
            ));
        }

        let bytes = symbol_bytes(&data);
        self.out.extend_from_slice(&[
            GS,
            0x68,
            BARCODE_HEIGHT_DOTS,
            GS,
            0x77,
            2,
            GS,
            0x48,
            0x30,
            GS,
            0x66,
            0x30,
            ESC,
            0x61,
            justification(align),
            GS,
            0x6B,
            barcode::function(system),
        ]);
        if barcode::declares_length(system) {
            self.out.push(bytes.len() as u8);
            self.out.extend_from_slice(bytes);
        } else {
            self.out.extend_from_slice(bytes);
            self.out.push(0x00);
        }
        Ok(())
    }

    /// Feeds the paper from the bottom of a block `height` dots tall to the next whole line.
    ///
    /// A raster or a barcode advances the paper by exactly its own height, with no line spacing
    /// after it. Without this the line after it would start straight under its last dot row, on
    /// paper the server and the preview count as part of the block. `ESC J` feeds without
    /// printing, and nothing is sent when the block already ends on a whole line.
    fn finish_line(&mut self, height: u32) {
        let pitch = u32::from(LINE_PITCH_DOTS);
        self.advance((pitch - height % pitch) % pitch);
    }

    /// `GS v 0` in normal density with the dots as they arrived, except for padding.
    ///
    /// A bit set in a row's padding lies past the image's width, so it is cleared rather than
    /// sent as a stray dot at the edge of the image.
    fn image(&mut self, image: &Image, align: Align) {
        let width = image.width_dots() as usize;
        let stride = width.div_ceil(8);
        let [xl, xh] = (stride as u16).to_le_bytes();
        let [yl, yh] = image.height_dots().to_le_bytes();
        self.out
            .extend_from_slice(&[ESC, 0x61, justification(align)]);
        self.out
            .extend_from_slice(&[GS, 0x76, 0x30, 0x00, xl, xh, yl, yh]);

        let used_bits = width % 8;
        let last_mask = if used_bits == 0 {
            0xFF
        } else {
            0xFFu8 << (8 - used_bits)
        };
        for row in image.packed().chunks(stride) {
            let (last, body) = row.split_last().expect("a row holds at least one byte");
            self.out.extend_from_slice(body);
            self.out.push(last & last_mask);
        }
    }
}

/// The 21-byte style preamble: font, emphasis, size, underline, justification, line pitch and
/// reverse printing, in the order the golden fixtures pin.
fn preamble(style: SpanStyle, align: Align) -> [u8; 21] {
    let font = match style.font() {
        Font::A => 0x30,
        Font::B => 0x31,
    };
    let size = ((style.width_mult() - 1) << 4) | (style.height_mult() - 1);
    [
        ESC,
        0x4D,
        font,
        ESC,
        0x45,
        style.bold() as u8,
        GS,
        0x21,
        size,
        ESC,
        0x2D,
        0x30 + style.underline(),
        ESC,
        0x61,
        justification(align),
        ESC,
        0x33,
        LINE_PITCH_DOTS,
        GS,
        0x42,
        style.invert() as u8,
    ]
}

fn justification(align: Align) -> u8 {
    match align {
        Align::Left => 0x30,
        Align::Center => 0x31,
        Align::Right => 0x32,
    }
}

/// The bytes sent for symbol data: the declared count is the UTF-16 length, and that many bytes
/// of the UTF-8 encoding follow. For ASCII the two agree. For anything else the data arrives cut
/// short. The golden fixtures pin that, so a symbol reaches every printer in the field as the
/// same bytes.
fn symbol_bytes(data: &str) -> &[u8] {
    &data.as_bytes()[..utf16::len(data)]
}

/// Symbol data for a `GS ( k` store command, refused when its length would wrap the two
/// length bytes the command declares it in.
fn stored_symbol_data<'a>(content: &'a str, what: &str) -> Result<&'a [u8], SymbolEncodingError> {
    let units = utf16::len(content);
    if units > MAX_STORED_SYMBOL_DATA {
        return Err(SymbolEncodingError::refused(
            what,
            &format!(
                "its data is {units} characters and its command can declare at most {MAX_STORED_SYMBOL_DATA}"
            ),
        ));
    }
    Ok(symbol_bytes(content))
}

/// The data a barcode command carries, which for Code 128 is never the content verbatim.
///
/// Code 128 names its code set inside the data, `{A`, `{B` or `{C`, and writes a literal
/// brace twice. Content from the server knows nothing of that convention, so every brace is
/// doubled and code set B is named in front. There is no path that passes content through
/// unescaped: letting a caller pick its own code set would make `{Barcode` ambiguous, and the
/// server's preview, which encodes the content as plain data, would disagree with the paper.
fn barcode_data(system: BarcodeSystem, content: &str) -> Result<String, SymbolEncodingError> {
    let data = if system == BarcodeSystem::Code128 {
        format!("{CODE128_SET_B}{}", content.replace('{', "{{"))
    } else {
        content.to_string()
    };

    // Function B declares its length in one byte. The escaping above adds two characters and
    // doubles every brace, so content the codec accepted can still overflow here.
    let units = utf16::len(&data);
    if barcode::declares_length(system) && units > MAX_FUNCTION_B_DATA {
        return Err(SymbolEncodingError::new(format!(
            "a {} barcode carries {units} characters once escaped, and its command can declare at most {MAX_FUNCTION_B_DATA}",
            system.wire()
        )));
    }
    Ok(data)
}
