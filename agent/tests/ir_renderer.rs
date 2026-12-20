//! The agent's half of the intermediate representation seam.
//!
//! The server compiles a job and this renders it. What is asserted here is that the wire shapes
//! reach the printer intact, and that a job carrying something this agent cannot render is
//! refused rather than partially printed.

mod support;

use std::sync::Arc;

use fenpos_agent::device::registry::DeviceRegistry;
use fenpos_agent::device::settings::Device;
use fenpos_agent::enums::{Align, BarcodeSystem, Codepage, CutMode, Font, Linefeed};
use fenpos_agent::link::ProtocolError;
use fenpos_agent::link::frames::{
    AssetRaster, ImageSource, WireDirective, WireJob, WireLine, WireSpacing, WireSpan,
};
use fenpos_agent::link::ir;
use fenpos_agent::print::CompiledJob;
use support::fixtures;

/// A 16x2 raster with a bit in each corner of interest, so a mirrored or reordered copy cannot
/// match.
const LOGO_DOTS: [u8; 4] = [0x80, 0x01, 0x00, 0xFF];

/// The raster command for the logo, followed by its dots exactly as synced.
const LOGO_COMMAND: [u8; 12] = [
    0x1D, b'v', b'0', 0x00, 0x02, 0x00, 0x02, 0x00, 0x80, 0x01, 0x00, 0xFF,
];

fn registry() -> DeviceRegistry {
    let registry = DeviceRegistry::new();
    registry.apply_rasters(vec![AssetRaster {
        name: "logo".to_string(),
        width_dots: 16,
        height_dots: 2,
        data: Arc::from(&LOGO_DOTS[..]),
    }]);
    registry
}

fn device() -> Device {
    fixtures::device("kitchen", 32, Codepage::Cp858)
}

fn job(lines: Vec<WireLine>) -> WireJob {
    WireJob {
        job_id: "j1".to_string(),
        device: "kitchen".to_string(),
        linefeed: Linefeed::Lf,
        lines,
    }
}

fn line(spans: Vec<WireSpan>) -> WireLine {
    WireLine {
        align: Align::Left,
        spans,
        directives: Vec::new(),
    }
}

fn directive_line(directives: Vec<WireDirective>) -> WireLine {
    WireLine {
        align: Align::Left,
        spans: Vec::new(),
        directives,
    }
}

fn span(text: &str) -> WireSpan {
    WireSpan {
        text: text.to_string(),
        bold: false,
        underline: 0,
        invert: false,
        width_mult: 1,
        height_mult: 1,
        font: Font::A,
    }
}

fn stored(name: &str, width_dots: u32) -> WireDirective {
    WireDirective::Image {
        source: ImageSource::Ref {
            name: name.to_string(),
            width_dots,
        },
        spacing: WireSpacing::DEFAULT,
    }
}

fn barcode(system: BarcodeSystem, content: &str) -> WireDirective {
    WireDirective::Barcode {
        system,
        content: content.to_string(),
        spacing: WireSpacing::DEFAULT,
    }
}

fn render(lines: Vec<WireLine>) -> Result<CompiledJob, ProtocolError> {
    ir::render(&job(lines), &device(), &registry())
}

fn rendered(lines: Vec<WireLine>) -> CompiledJob {
    render(lines).unwrap_or_else(|error| panic!("refused: {error}"))
}

fn refused(lines: Vec<WireLine>) -> ProtocolError {
    match render(lines) {
        Ok(job) => panic!("rendered {} bytes", job.bytes()),
        Err(error) => error,
    }
}

fn index_of(payload: &[u8], needle: &[u8]) -> Option<usize> {
    payload
        .windows(needle.len())
        .position(|window| window == needle)
}

fn contains(payload: &[u8], needle: &[u8]) -> bool {
    index_of(payload, needle).is_some()
}

/// The exact data bytes of the Code 128 command, `GS k 73 n d1..dn`, read out of the command
/// rather than searched for, because what matters is what the printer is told the data is.
fn code128_data(job: &CompiledJob) -> String {
    let command = index_of(&job.payload, &[0x1D, b'k', 73]).expect("a Code 128 command");
    let length = job.payload[command + 3] as usize;
    String::from_utf8(job.payload[command + 4..command + 4 + length].to_vec()).expect("ASCII")
}

#[test]
fn renders_text_into_the_payload() {
    let job = rendered(vec![line(vec![span("Kahvi 2.50")])]);

    assert!(contains(&job.payload, b"Kahvi 2.50"));
    assert_eq!(job.lines, 1);
}

/// The golden fixtures pin the bytes. This pins that the buffer is sized up front: five bytes of
/// initialisation plus, per line, its text, eight bytes for each span's style and sixteen spare.
#[test]
fn sizes_the_render_buffer_from_the_lines() {
    let job = rendered(vec![
        line(vec![span("Kahvi"), span("2.50")]),
        line(vec![span("Total")]),
    ]);

    let estimate = 5 + (5 + 4 + 8 * 2 + 16) + (5 + 8 + 16);
    assert!(job.payload.len() <= estimate);
    assert_eq!(job.payload.capacity(), estimate);
}

#[test]
fn counts_only_lines_that_advance_the_paper() {
    let job = rendered(vec![
        line(vec![span("one")]),
        line(vec![span("two")]),
        directive_line(vec![WireDirective::Cut(CutMode::Full)]),
    ]);

    assert_eq!(job.lines, 2);
}

#[test]
fn renders_a_job_that_is_only_directives() {
    let job = rendered(vec![directive_line(vec![WireDirective::Cut(
        CutMode::Full,
    )])]);

    assert_eq!(job.lines, 0);
    assert!(job.bytes() > 0);
}

#[test]
fn accepts_both_cut_modes() {
    for mode in [CutMode::Full, CutMode::Partial] {
        assert!(rendered(vec![directive_line(vec![WireDirective::Cut(mode)])]).bytes() > 0);
    }
}

#[test]
fn accepts_a_feed() {
    assert!(rendered(vec![directive_line(vec![WireDirective::Feed(3)])]).bytes() > 0);
}

#[test]
fn renders_a_qr_code() {
    let job = rendered(vec![directive_line(vec![WireDirective::Qr {
        content: "https://fenpos.test".to_string(),
        size: 6,
        spacing: WireSpacing::DEFAULT,
    }])]);

    assert!(contains(&job.payload, &[0x1D, b'(', b'k']));
    assert!(contains(&job.payload, b"https://fenpos.test"));
    assert_eq!(job.lines, 0);
}

#[test]
fn sends_the_qr_module_size_it_was_given() {
    for size in [1u8, 6, 16] {
        let job = rendered(vec![directive_line(vec![WireDirective::Qr {
            content: "x".to_string(),
            size,
            spacing: WireSpacing::DEFAULT,
        }])]);

        assert!(
            contains(&job.payload, &[0x1D, b'(', b'k', 0x03, 0x00, 49, 67, size]),
            "module size {size} should reach function 067"
        );
    }
}

#[test]
fn sends_the_pdf417_error_level_it_was_given() {
    for level in 0u8..=8 {
        let job = rendered(vec![directive_line(vec![WireDirective::Pdf417 {
            content: "x".to_string(),
            error_level: level,
            columns: 5,
            spacing: WireSpacing::DEFAULT,
        }])]);

        assert!(
            contains(
                &job.payload,
                &[0x1D, b'(', b'k', 0x04, 0x00, 48, 69, 48, 48 + level]
            ),
            "error level {level} should reach function 069"
        );
    }
}

#[test]
fn renders_a_linear_barcode() {
    let job = rendered(vec![directive_line(vec![barcode(
        BarcodeSystem::Ean13,
        "4006381333931",
    )])]);

    assert!(contains(&job.payload, &[0x1D, b'k', 0x02]));
    assert!(contains(&job.payload, b"4006381333931"));
}

#[test]
fn supplies_a_code128_code_set_when_the_content_does_not() {
    let job = rendered(vec![directive_line(vec![barcode(
        BarcodeSystem::Code128,
        "ORDER-42",
    )])]);

    assert_eq!(code128_data(&job), "{BORDER-42");
}

#[test]
fn doubles_a_brace_inside_code128_content() {
    let job = rendered(vec![directive_line(vec![barcode(
        BarcodeSystem::Code128,
        "A{B",
    )])]);

    assert_eq!(code128_data(&job), "{BA{{B");
}

#[test]
fn treats_content_that_looks_like_a_code_set_as_literal_data() {
    let job = rendered(vec![directive_line(vec![barcode(
        BarcodeSystem::Code128,
        "{Barcode",
    )])]);

    assert_eq!(code128_data(&job), "{B{{Barcode");
}

#[test]
fn escapes_a_brace_that_names_no_code_set() {
    let job = rendered(vec![directive_line(vec![barcode(
        BarcodeSystem::Code128,
        "{X",
    )])]);

    assert_eq!(code128_data(&job), "{B{{X");
}

#[test]
fn sends_the_pdf417_column_count_it_was_given() {
    for columns in [1u8, 2, 5, 14, 30] {
        let job = rendered(vec![directive_line(vec![WireDirective::Pdf417 {
            content: "ORDER-42".to_string(),
            error_level: 3,
            columns,
            spacing: WireSpacing::DEFAULT,
        }])]);

        assert!(
            contains(
                &job.payload,
                &[0x1D, b'(', b'k', 0x03, 0x00, 48, 65, columns]
            ),
            "column count {columns} should reach function 065"
        );
    }
}

#[test]
fn renders_pdf417() {
    let job = rendered(vec![directive_line(vec![WireDirective::Pdf417 {
        content: "ORDER-42".to_string(),
        error_level: 3,
        columns: 5,
        spacing: WireSpacing::DEFAULT,
    }])]);

    assert!(contains(&job.payload, b"ORDER-42"));
}

#[test]
fn pulses_the_drawer_on_either_pin() {
    let pin2 = rendered(vec![directive_line(vec![WireDirective::Drawer(2)])]);
    let pin5 = rendered(vec![directive_line(vec![WireDirective::Drawer(5)])]);

    assert!(contains(&pin2.payload, &[0x1B, 0x70, 0x00, 0x19, 0xFA]));
    assert!(contains(&pin5.payload, &[0x1B, 0x70, 0x01, 0x19, 0xFA]));
}

#[test]
fn charges_a_drawer_pulse_no_lines_because_it_prints_nothing() {
    let job = rendered(vec![
        line(vec![span("Thanks")]),
        directive_line(vec![WireDirective::Drawer(2)]),
    ]);

    assert_eq!(job.lines, 1);
}

/// The ported test sends a feed of 999. The wire type holds a feed in a byte, so the value out of
/// a printer's range that can still be represented here is zero.
#[test]
fn refuses_a_feed_beyond_what_a_printer_accepts() {
    let error = refused(vec![directive_line(vec![WireDirective::Feed(0)])]);

    assert_eq!(error.message(), "feed lines must be 1..255, got 0");
}

#[test]
fn refuses_a_drawer_pin_a_printer_does_not_have() {
    let error = refused(vec![directive_line(vec![WireDirective::Drawer(3)])]);

    assert_eq!(error.message(), "drawer pin must be 2 or 5, got 3");
}

#[test]
fn refuses_a_qr_module_size_a_printer_does_not_accept() {
    let error = refused(vec![directive_line(vec![WireDirective::Qr {
        content: "x".to_string(),
        size: 17,
        spacing: WireSpacing::DEFAULT,
    }])]);

    assert_eq!(error.message(), "QR module size must be 1..16, got 17");
}

#[test]
fn refuses_a_span_style_out_of_range() {
    let mut wide = span("wide");
    wide.width_mult = 9;

    let error = refused(vec![line(vec![wide])]);

    assert_eq!(error.message(), "widthMult must be 1..8, got 9");
}

#[test]
fn refuses_content_the_symbology_cannot_encode_rather_than_printing_a_stripe() {
    let error = refused(vec![directive_line(vec![barcode(
        BarcodeSystem::Itf,
        "12345",
    )])]);

    // The encoder's own words are all the operator has to go on.
    assert!(
        error
            .message()
            .starts_with("this printer cannot encode that ITF barcode"),
        "{}",
        error.message()
    );
}

#[test]
fn renders_an_empty_job_without_failing() {
    assert_eq!(rendered(Vec::new()).lines, 0);
}

#[test]
fn prints_the_dots_synced_for_a_stored_image() {
    let job = rendered(vec![directive_line(vec![stored("logo", 16)])]);

    assert!(contains(&job.payload, &LOGO_COMMAND));
}

/// A job from a server that sends no spacing prints a stored image as before: its dots, then
/// the feed to the next whole line.
#[test]
fn feeds_an_unspaced_image_on_to_the_next_whole_line() {
    let job = rendered(vec![directive_line(vec![stored("logo", 16)])]);

    assert!(
        job.payload
            .ends_with(&[&LOGO_COMMAND[..], &[0x1B, 0x4A, 28]].concat())
    );
}

#[test]
fn carries_the_spacing_a_job_asks_for_onto_every_block() {
    let spacing = WireSpacing {
        before: 7,
        after: Some(9),
        left: 12,
        right: 0,
    };
    let job = rendered(vec![directive_line(vec![
        WireDirective::Image {
            source: ImageSource::Ref {
                name: "logo".to_string(),
                width_dots: 16,
            },
            spacing,
        },
        WireDirective::Qr {
            content: "x".to_string(),
            size: 3,
            spacing,
        },
        WireDirective::Barcode {
            system: BarcodeSystem::Code39,
            content: "AB".to_string(),
            spacing,
        },
        WireDirective::Pdf417 {
            content: "x".to_string(),
            error_level: 1,
            columns: 2,
            spacing,
        },
    ])]);

    let before = [0x1B, 0x4A, 7];
    let after = [0x1B, 0x4A, 9];
    // 32 columns are 384 dots: 384 - 12 = 372 = 0x0174.
    let narrow = [0x1D, 0x4C, 12, 0x00, 0x1D, 0x57, 0x74, 0x01];
    let count = |needle: &[u8]| {
        job.payload
            .windows(needle.len())
            .filter(|w| *w == needle)
            .count()
    };
    assert_eq!(4, count(&before));
    assert_eq!(4, count(&after));
    assert_eq!(4, count(&narrow));
}

#[test]
fn prints_the_dots_a_job_carries_for_itself() {
    let inline = WireDirective::Image {
        source: ImageSource::Inline {
            width_dots: 16,
            height_dots: 2,
            data: Arc::from(&LOGO_DOTS[..]),
        },
        spacing: WireSpacing::DEFAULT,
    };

    let job = ir::render(
        &job(vec![directive_line(vec![inline])]),
        &device(),
        &DeviceRegistry::new(),
    )
    .expect("rendered");

    assert!(contains(&job.payload, &LOGO_COMMAND));
}

#[test]
fn refuses_an_inline_image_whose_dots_do_not_fill_its_rectangle() {
    let inline = WireDirective::Image {
        source: ImageSource::Inline {
            width_dots: 16,
            height_dots: 3,
            data: Arc::from(&LOGO_DOTS[..]),
        },
        spacing: WireSpacing::DEFAULT,
    };

    let error = refused(vec![directive_line(vec![inline])]);

    assert_eq!(error.message(), "a 16x3 image is 6 bytes of dots, got 4");
}

#[test]
fn charges_an_image_no_text_lines() {
    let job = rendered(vec![
        line(vec![span("Thanks")]),
        directive_line(vec![stored("logo", 16)]),
    ]);

    assert_eq!(job.lines, 1);
}

#[test]
fn refuses_a_stored_image_this_agent_was_never_sent() {
    let error = refused(vec![directive_line(vec![stored("stamp", 16)])]);

    assert_eq!(
        error.message(),
        "This agent has no image called 'stamp' at 16 dots wide; it may not have been synced yet"
    );
}

#[test]
fn refuses_a_stored_image_at_a_width_that_was_not_synced() {
    let error = refused(vec![directive_line(vec![stored("logo", 24)])]);

    assert!(error.message().contains("24"), "{}", error.message());
}

#[test]
fn a_bundled_image_name_is_not_a_synced_raster() {
    // The bundled logo is for jobs composed on this machine. A job from the server names only
    // what the server synced, so a reference to the bundled name is a miss like any other.
    let error = refused(vec![directive_line(vec![stored("fenpos", 384)])]);

    assert!(error.message().contains("'fenpos'"), "{}", error.message());
}
