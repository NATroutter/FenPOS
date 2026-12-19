//! Turns a job the server compiled into the bytes a printer takes.
//!
//! This is the agent's half of the intermediate representation seam. The server did the work
//! that needs to fail loudly and synchronously (parsing markup, enforcing limits, wrapping to the
//! paper width, checking every character against the codepage), so by the time a job arrives
//! here it is printable or the hardware is broken. What remains is mechanical: map the wire
//! shapes onto the render model and let the ESC/POS renderer emit.
//!
//! The two models are deliberately separate. The render model carries a source column used to
//! point at the exact character a codepage rejected, which means something only while parsing
//! markup, a concern that lives on the server and has no representation on the wire.

use crate::device::registry::DeviceRegistry;
use crate::device::settings::Device;
use crate::encoding::escpos;
use crate::link::ProtocolError;
use crate::link::frames::{ImageSource, WireDirective, WireJob, WireLine, WireSpacing, WireSpan};
use crate::markup::model::{Directive, Image, Line, ModelError, Spacing, Span, SpanStyle};
use crate::print::CompiledJob;

/// Source column recorded for spans that came off the wire.
///
/// Zero rather than a guess: there is no source text on this side to have a column in, and a
/// fabricated number would be worse than an obviously absent one if it ever reached a diagnostic.
const NO_SOURCE_COLUMN: usize = 0;

/// Renders a dispatched job for `device`, whose codepage and paper width it prints with.
///
/// `registry` holds the images the server synced, which a stored image reference is resolved
/// against. Refuses a job carrying something this agent cannot render: a value past what a
/// printer accepts, an image it was never sent, or content a symbol encoder cannot express.
pub fn render(
    job: &WireJob,
    device: &Device,
    registry: &DeviceRegistry,
) -> Result<CompiledJob, ProtocolError> {
    let lines = job
        .lines
        .iter()
        .map(|wire| to_line(wire, registry))
        .collect::<Result<Vec<Line>, ProtocolError>>()?;

    // A symbol encoder refusing its content, which the server's format rules do not catch in
    // every case: a check digit it cannot verify, or a symbology whose alphabet is narrower here
    // than there. The job is failed with the encoder's own words.
    let payload = escpos::render(
        &lines,
        device.print.codepage(),
        job.linefeed,
        device.print.columns(),
    )
    .map_err(|error| ProtocolError::new(error.message()))?;

    Ok(CompiledJob {
        payload,
        lines: count_text_lines(&lines),
    })
}

fn to_line(wire: &WireLine, registry: &DeviceRegistry) -> Result<Line, ProtocolError> {
    let spans = wire
        .spans
        .iter()
        .map(to_span)
        .collect::<Result<Vec<Span>, ProtocolError>>()?;
    let directives = wire
        .directives
        .iter()
        .map(|directive| to_directive(directive, registry))
        .collect::<Result<Vec<Directive>, ProtocolError>>()?;

    // A fill is resolved on the server, so a line off the wire never carries one. Nor is it
    // wrapped again: the server already broke it to the paper width.
    Ok(Line {
        align: wire.align,
        wrap: None,
        spans,
        fills: Vec::new(),
        directives,
    })
}

fn to_span(wire: &WireSpan) -> Result<Span, ProtocolError> {
    let style = SpanStyle::new(
        wire.bold,
        i64::from(wire.underline),
        wire.invert,
        i64::from(wire.width_mult),
        i64::from(wire.height_mult),
        wire.font,
    )
    .map_err(refused)?;
    Ok(Span {
        text: wire.text.clone(),
        style,
        source_column: NO_SOURCE_COLUMN,
    })
}

/// Maps a wire directive onto the render model.
///
/// The codec bounds each field against the server's own limits, and the model's constructors
/// bound them again against what a printer accepts. A server that sends past the second is
/// refused rather than clamped.
///
/// The two image shapes converge here, because to the renderer they are the same thing: a
/// rectangle of dots. All that differs is where the dots came from.
fn to_directive(
    directive: &WireDirective,
    registry: &DeviceRegistry,
) -> Result<Directive, ProtocolError> {
    let built = match directive {
        WireDirective::Cut(mode) => Ok(Directive::cut(*mode)),
        WireDirective::Feed(lines) => Directive::feed(i64::from(*lines)),
        WireDirective::Qr {
            content,
            size,
            spacing,
        } => Directive::qr(content.clone(), i64::from(*size)).map(spaced(spacing)),
        WireDirective::Barcode {
            system,
            content,
            spacing,
        } => Directive::barcode(*system, content.clone()).map(spaced(spacing)),
        WireDirective::Pdf417 {
            content,
            error_level,
            columns,
            spacing,
        } => Directive::pdf417(
            content.clone(),
            i64::from(*error_level),
            i64::from(*columns),
        )
        .map(spaced(spacing)),
        WireDirective::Drawer(pin) => Directive::drawer(i64::from(*pin)),
        WireDirective::Image {
            source: ImageSource::Ref { name, width_dots },
            spacing,
        } => {
            return synced(name, *width_dots, registry).map(spaced(spacing));
        }
        WireDirective::Image {
            source:
                ImageSource::Inline {
                    width_dots,
                    height_dots,
                    data,
                },
            spacing,
        } => Image::new(*width_dots, *height_dots, data.clone())
            .map(Directive::image)
            .map(spaced(spacing)),
    };
    built.map_err(refused)
}

/// Carries the wire's spacing onto a built directive.
fn spaced(spacing: &WireSpacing) -> impl Fn(Directive) -> Directive + '_ {
    move |directive| {
        directive.with_spacing(Spacing {
            before: u16::from(spacing.before),
            after: spacing.after.map(u16::from),
            left: spacing.left,
            right: spacing.right,
        })
    }
}

/// Finds the dots for an image the server said this agent already holds.
///
/// It usually does: the rasters arrive with every `config.sync`, and a job is only dispatched to
/// an agent the server believes it has configured. The gap is real all the same (an image
/// uploaded while a job was in flight, or one the server had to leave out of a full
/// configuration frame), and the job is then failed by name rather than printed with a blank
/// space where the logo was, which nobody notices until a customer is holding the receipt.
///
/// Only synced rasters are consulted, at exactly the width asked for. A raster is dithered for
/// one paper width and is not a picture at another, and the bundled images serve jobs composed
/// on this machine, never ones the server compiled.
fn synced(
    name: &str,
    width_dots: u32,
    registry: &DeviceRegistry,
) -> Result<Directive, ProtocolError> {
    let raster = registry.raster(name, width_dots).ok_or_else(|| {
        ProtocolError::new(format!(
            "This agent has no image called '{name}' at {width_dots} dots wide; it may not have been synced yet"
        ))
    })?;
    Image::new(raster.width_dots, raster.height_dots, raster.data)
        .map(Directive::image)
        .map_err(refused)
}

fn refused(error: ModelError) -> ProtocolError {
    ProtocolError::new(error.message())
}

/// Counts lines that advance the paper. Directive-only lines do not.
fn count_text_lines(lines: &[Line]) -> u32 {
    let count = lines
        .iter()
        .filter(|line| !line.is_directive_only())
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}
