//! Behavioural tests for the ESC/POS renderer.
//!
//! The first group asserts specific command runs. The second group pins whole recorded byte
//! streams, so a difference anywhere in a job shows up rather than only in the commands the first
//! group looks for.

use fenpos_agent::encoding::escpos::{SymbolEncodingError, render};
use fenpos_agent::enums::{Align, BarcodeSystem, Codepage, CutMode, Font, Linefeed};
use fenpos_agent::markup::model::{Directive, Fill, Image, Line, Spacing, Span, SpanStyle};

const INITIALIZE: &[u8] = &[0x1B, 0x40];
const SELECT_CP858: &[u8] = &[0x1B, 0x74, 0x13];
const BOLD_ON: &[u8] = &[0x1B, 0x45, 0x01];
const BOLD_OFF: &[u8] = &[0x1B, 0x45, 0x00];
/// `GS V 65 0` and `GS V 66 0`: function B, which feeds the last printed line past the blade
/// before it cuts, so nothing printed above the cut ends up on the next receipt.
const CUT_FULL: &[u8] = &[0x1D, 0x56, 0x41, 0x00];
const CUT_PARTIAL: &[u8] = &[0x1D, 0x56, 0x42, 0x00];
const CENTRE_JUSTIFY: &[u8] = &[0x1B, 0x61, 0x31];
const DRAWER_PIN_2: &[u8] = &[0x1B, 0x70, 0x00, 0x19, 0xFA];
const DRAWER_PIN_5: &[u8] = &[0x1B, 0x70, 0x01, 0x19, 0xFA];

/// A 16x2 raster, two bytes a row and deliberately asymmetric, so a reversed bit order or
/// swapped rows give a different sequence.
const ASYMMETRIC_DOTS: [u8; 4] = [0x80, 0x01, 0x00, 0xFF];

// -------------------------------------------------------------------------
// Helpers
// -------------------------------------------------------------------------

fn plain() -> SpanStyle {
    SpanStyle::PLAIN
}

fn bold() -> SpanStyle {
    SpanStyle::PLAIN.with_bold(true)
}

fn span(text: &str, style: SpanStyle) -> Span {
    Span {
        text: text.to_string(),
        style,
        source_column: 1,
    }
}

fn text_line(align: Align, spans: Vec<Span>) -> Line {
    Line {
        align,
        wrap: None,
        spans,
        fills: Vec::new(),
        directives: Vec::new(),
    }
}

fn directive_line(align: Align, directive: Directive) -> Line {
    Line {
        align,
        wrap: None,
        spans: Vec::new(),
        fills: Vec::new(),
        directives: vec![directive],
    }
}

fn bold_line(text: &str) -> Line {
    text_line(Align::Left, vec![span(text, bold())])
}

fn ok(lines: &[Line], cp: Codepage, linefeed: Linefeed, columns: u16) -> Vec<u8> {
    render(lines, cp, linefeed, columns).expect("render should succeed")
}

fn err(lines: &[Line]) -> SymbolEncodingError {
    render(lines, Codepage::Cp858, Linefeed::Lf, 42).expect_err("render should refuse")
}

fn render_text(text: &str, cp: Codepage, linefeed: Linefeed) -> Vec<u8> {
    ok(
        &[text_line(Align::Left, vec![span(text, plain())])],
        cp,
        linefeed,
        42,
    )
}

fn qr(content: &str, size: i64) -> Directive {
    Directive::qr(content.to_string(), size).unwrap()
}

fn barcode(system: BarcodeSystem, content: &str) -> Directive {
    Directive::barcode(system, content.to_string()).unwrap()
}

fn image(width: u32, height: u32, dots: &[u8]) -> Directive {
    Directive::image(Image::new(width, height, dots.to_vec()).unwrap())
}

fn index_of(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    index_of(haystack, needle).is_some()
}

fn count(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

/// Parses a space-separated hex dump, the form the recorded output is kept in.
fn hex(dump: &str) -> Vec<u8> {
    dump.split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect()
}

// -------------------------------------------------------------------------
// Command runs
// -------------------------------------------------------------------------

/// Jobs share a device, so a job that left the printer bold would corrupt the next receipt.
#[test]
fn starts_every_job_by_resetting_the_printer_and_selecting_the_codepage() {
    let output = render_text("hi", Codepage::Cp858, Linefeed::Lf);

    assert_eq!(
        index_of(&output, INITIALIZE),
        Some(0),
        "job must begin with ESC @"
    );
    assert_eq!(
        index_of(&output, SELECT_CP858),
        Some(2),
        "codepage must be selected up front"
    );
}

#[test]
fn emits_text_followed_by_the_linefeed() {
    let output = render_text("hi", Codepage::Cp858, Linefeed::Lf);

    assert!(output.ends_with(b"hi\x0A"));
}

#[test]
fn crlf_policy_emits_carriage_return_before_linefeed() {
    assert!(render_text("hi", Codepage::Cp858, Linefeed::Crlf).ends_with(b"hi\x0D\x0A"));
}

#[test]
fn none_policy_emits_no_line_terminator() {
    assert!(render_text("hi", Codepage::Cp858, Linefeed::None).ends_with(b"hi"));
}

#[test]
fn encodes_text_in_the_device_codepage() {
    let output = render_text("€", Codepage::Cp858, Linefeed::None);

    assert!(contains(&output, &[0xD5]), "euro sign is 0xD5 in CP858");
}

#[test]
fn emits_bold_on_and_off_around_a_bold_span() {
    // What "<bold>a</bold>b" parses to.
    let line = text_line(Align::Left, vec![span("a", bold()), span("b", plain())]);

    let output = ok(&[line], Codepage::Cp858, Linefeed::Lf, 42);

    assert!(contains(&output, BOLD_ON));
    assert!(contains(&output, BOLD_OFF));
}

/// The reason the renderer tracks style itself: re-sending the whole preamble on every
/// write costs real printing time on a 9600 baud link.
#[test]
fn emits_style_config_only_once_for_consecutive_spans_of_equal_style() {
    // What "a&lt;b" parses to: three separate spans sharing one style.
    let line = text_line(
        Align::Left,
        vec![span("a", plain()), span("<", plain()), span("b", plain())],
    );

    let output = ok(&[line], Codepage::Cp858, Linefeed::Lf, 42);

    assert_eq!(
        count(&output, BOLD_OFF),
        1,
        "the shared style preamble should be written once, not once per span"
    );
}

#[test]
fn directive_only_line_emits_no_linefeed() {
    let output = ok(
        &[directive_line(Align::Left, Directive::cut(CutMode::Full))],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    assert!(contains(&output, CUT_FULL));
    assert!(
        !contains(&output, &[0x0A]),
        "a cut must not also advance paper"
    );
}

#[test]
fn partial_cut_emits_the_partial_cut_command() {
    let output = ok(
        &[directive_line(
            Align::Left,
            Directive::cut(CutMode::Partial),
        )],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    assert!(contains(&output, CUT_PARTIAL));
}

/// Asserted as a contiguous run rather than a byte count: the underline-off command is
/// `1B 2D 30`, whose middle byte is itself `-`.
#[test]
fn rule_fills_the_configured_width() {
    let output = ok(
        &[directive_line(
            Align::Left,
            Directive::rule("-".to_string()).unwrap(),
        )],
        Codepage::Cp858,
        Linefeed::Lf,
        12,
    );

    assert!(
        contains(&output, "-".repeat(12).as_bytes()),
        "rule should span the full configured width"
    );
    assert!(
        !contains(&output, "-".repeat(13).as_bytes()),
        "rule should not exceed the configured width"
    );
}

/// A feed writes a default style preamble of its own, so text after it must restate its style.
#[test]
fn restates_style_after_a_feed_because_feed_resets_the_printer() {
    let lines = [
        bold_line("a"),
        directive_line(Align::Left, Directive::feed(2).unwrap()),
        bold_line("b"),
    ];

    let output = ok(&lines, Codepage::Cp858, Linefeed::Lf, 42);

    assert_eq!(
        count(&output, BOLD_ON),
        2,
        "bold must be re-sent after the feed reset the printer"
    );
}

/// Each symbol command carries its own justification, so the line's alignment has to reach
/// the block rather than being left to whatever the last span set.
#[test]
fn takes_a_symbols_justification_from_its_line() {
    let output = ok(
        &[directive_line(Align::Center, qr("x", 3))],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    assert!(contains(&output, CENTRE_JUSTIFY));
}

#[test]
fn restates_style_after_a_symbol_because_the_symbol_writes_its_own_preamble() {
    let lines = [
        bold_line("a"),
        directive_line(Align::Left, qr("x", 3)),
        bold_line("b"),
    ];

    let output = ok(&lines, Codepage::Cp858, Linefeed::Lf, 42);

    assert_eq!(
        count(&output, BOLD_ON),
        2,
        "bold must be re-sent after the symbol wrote its own preamble"
    );
}

#[test]
fn emits_the_drawer_pulse_for_either_pin() {
    let pin2 = ok(
        &[directive_line(Align::Left, Directive::drawer(2).unwrap())],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );
    let pin5 = ok(
        &[directive_line(Align::Left, Directive::drawer(5).unwrap())],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    assert!(contains(&pin2, DRAWER_PIN_2));
    assert!(contains(&pin5, DRAWER_PIN_5));
}

/// The pulse writes no style of its own, so it must not cost a needless preamble.
#[test]
fn keeps_the_cached_style_across_a_drawer_pulse() {
    let lines = [
        bold_line("a"),
        directive_line(Align::Left, Directive::drawer(2).unwrap()),
        bold_line("b"),
    ];

    let output = ok(&lines, Codepage::Cp858, Linefeed::Lf, 42);

    assert_eq!(
        count(&output, BOLD_ON),
        1,
        "a pulse changes no style, so the preamble should not be re-sent"
    );
}

#[test]
fn emits_the_raster_command_with_the_dots_exactly_as_they_arrived() {
    let output = ok(
        &[directive_line(Align::Left, image(16, 2, &ASYMMETRIC_DOTS))],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    // GS v 0 m, then the width in bytes and the height in dots, each little-endian.
    assert!(
        contains(
            &output,
            &[
                0x1D, b'v', b'0', 0x00, 0x02, 0x00, 0x02, 0x00, 0x80, 0x01, 0x00, 0xFF
            ]
        ),
        "the raster command must carry the packed dots unchanged"
    );
}

/// Nine dots across is two bytes with seven bits of paper on the end, and the command
/// counts bytes.
#[test]
fn counts_a_rows_padding_as_part_of_the_raster() {
    let dots = [0x80, 0x00, 0x80, 0x00, 0x80, 0x00];

    let output = ok(
        &[directive_line(Align::Left, image(9, 3, &dots))],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    assert!(
        contains(
            &output,
            &[
                0x1D, b'v', b'0', 0x00, 0x02, 0x00, 0x03, 0x00, 0x80, 0x00, 0x80, 0x00, 0x80, 0x00
            ]
        ),
        "two bytes a row, three rows, padding included"
    );
}

/// A raster taller than one byte's worth of height is still one command, not a stack of bands.
#[test]
fn emits_one_command_for_a_tall_raster() {
    let dots = [0xA5u8; 300];

    let output = ok(
        &[directive_line(Align::Left, image(8, 300, &dots))],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    assert_eq!(count(&output, &[0x1D, b'v', b'0']), 1);
    // 300 dots of height is 0x012C, low byte first.
    assert!(contains(
        &output,
        &[0x1D, b'v', b'0', 0x00, 0x01, 0x00, 0x2C, 0x01]
    ));
}

#[test]
fn takes_an_images_justification_from_its_line() {
    let output = ok(
        &[directive_line(
            Align::Center,
            image(16, 2, &ASYMMETRIC_DOTS),
        )],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    assert!(contains(&output, CENTRE_JUSTIFY));
}

#[test]
fn restates_style_after_an_image_because_the_raster_writes_its_own_preamble() {
    let lines = [
        bold_line("a"),
        directive_line(Align::Left, image(16, 2, &ASYMMETRIC_DOTS)),
        bold_line("b"),
    ];

    let output = ok(&lines, Codepage::Cp858, Linefeed::Lf, 42);

    assert_eq!(
        count(&output, BOLD_ON),
        2,
        "bold must be re-sent after the raster wrote its own preamble"
    );
}

/// A symbology refusing its content arrives as a symbol encoding error carrying the
/// encoder's own words, so the whole message is pinned.
#[test]
fn reports_an_encoder_refusal_as_an_encoding_failure_carrying_its_cause() {
    let refusal = err(&[directive_line(
        Align::Left,
        barcode(BarcodeSystem::Ean8, "not-digits"),
    )]);

    assert!(refusal.message().contains("EAN8"), "{}", refusal.message());
    assert_eq!(
        refusal.message(),
        r#"this printer cannot encode that EAN8 barcode: data must match with "^\d{7,8}$""#
    );
}

#[test]
fn refuses_a_code128_payload_that_escaping_pushes_past_the_length_byte() {
    let refusal = err(&[directive_line(
        Align::Left,
        barcode(BarcodeSystem::Code128, &"{".repeat(200)),
    )]);

    assert!(refusal.message().contains("255"), "{}", refusal.message());
    assert_eq!(
        refusal.message(),
        "a CODE128 barcode carries 402 characters once escaped, and its command can declare at most 255"
    );
}

/// The exact boundary: "{B" is two characters of the 255 the length byte can declare, so
/// 253 characters of plain content fills it exactly.
#[test]
fn renders_a_code128_payload_exactly_at_the_length_byte_and_refuses_one_character_more() {
    let at_bound = directive_line(
        Align::Left,
        barcode(BarcodeSystem::Code128, &"A".repeat(253)),
    );
    assert!(render(&[at_bound], Codepage::Cp858, Linefeed::Lf, 42).is_ok());

    let past_bound = directive_line(
        Align::Left,
        barcode(BarcodeSystem::Code128, &"A".repeat(254)),
    );
    let refusal = err(&[past_bound]);
    assert!(refusal.message().contains("255"), "{}", refusal.message());
}

// -------------------------------------------------------------------------
// Length fields too large for their bytes
// -------------------------------------------------------------------------

/// The QR store command declares its length in two bytes. A masked length would make the printer
/// read the wrong amount of data and consume the rest of the job.
#[test]
fn refuses_a_qr_whose_length_would_wrap() {
    let refusal = err(&[directive_line(Align::Left, qr(&"A".repeat(70_000), 6))]);

    assert!(refusal.message().contains("QR"), "{}", refusal.message());
}

#[test]
fn renders_a_qr_at_the_largest_length_the_command_can_declare_and_refuses_one_more() {
    let at_bound = ok(
        &[directive_line(Align::Left, qr(&"A".repeat(65_532), 6))],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );
    assert!(contains(
        &at_bound,
        &[0x1D, 0x28, 0x6B, 0xFF, 0xFF, 0x31, 0x50, 0x30]
    ));

    assert!(
        render(
            &[directive_line(Align::Left, qr(&"A".repeat(65_533), 6))],
            Codepage::Cp858,
            Linefeed::Lf,
            42
        )
        .is_err()
    );
}

#[test]
fn refuses_a_pdf417_whose_length_would_wrap() {
    let pdf = Directive::pdf417("A".repeat(65_533), 1, 3).unwrap();

    let refusal = err(&[directive_line(Align::Left, pdf)]);

    assert!(
        refusal.message().contains("PDF417"),
        "{}",
        refusal.message()
    );
}

// -------------------------------------------------------------------------
// Whole recorded streams
// -------------------------------------------------------------------------

#[test]
fn matches_recorded_bytes_for_plain_text() {
    assert_eq!(
        render_text("hi", Codepage::Cp858, Linefeed::Lf),
        hex(
            "1B 40 1B 74 13 1B 4D 30 1B 45 00 1D 21 00 1B 2D 30 1B 61 30 1B 33 1E 1D 42 00 68 69 0A"
        )
    );
}

#[test]
fn matches_recorded_bytes_for_every_style_field() {
    let fancy = SpanStyle::new(true, 2, true, 2, 3, Font::B).unwrap();
    let line = text_line(
        Align::Right,
        vec![
            span("a", fancy),
            span("b", plain().with_underline(1).unwrap()),
        ],
    );

    assert_eq!(
        ok(&[line], Codepage::Cp858, Linefeed::Crlf, 42),
        hex(
            "1B 40 1B 74 13 1B 4D 31 1B 45 01 1D 21 12 1B 2D 32 1B 61 32 1B 33 1E 1D 42 01 61 \
             1B 4D 30 1B 45 00 1D 21 00 1B 2D 31 1B 61 32 1B 33 1E 1D 42 00 62 0D 0A"
        )
    );
}

#[test]
fn matches_recorded_bytes_for_size_extremes_and_font_b() {
    let line = text_line(
        Align::Left,
        vec![
            span("a", plain().with_size(8, 8).unwrap()),
            span("b", plain().with_size(1, 8).unwrap()),
            span("c", plain().with_size(8, 1).unwrap()),
            span("d", plain().with_invert(true).with_font(Font::B)),
        ],
    );

    assert_eq!(
        ok(&[line], Codepage::Cp858, Linefeed::Lf, 42),
        hex(
            "1B 40 1B 74 13 1B 4D 30 1B 45 00 1D 21 77 1B 2D 30 1B 61 30 1B 33 1E 1D 42 00 61 \
             1B 4D 30 1B 45 00 1D 21 07 1B 2D 30 1B 61 30 1B 33 1E 1D 42 00 62 \
             1B 4D 30 1B 45 00 1D 21 70 1B 2D 30 1B 61 30 1B 33 1E 1D 42 00 63 \
             1B 4D 31 1B 45 00 1D 21 00 1B 2D 30 1B 61 30 1B 33 1E 1D 42 01 64 0A"
        )
    );
}

#[test]
fn matches_recorded_bytes_for_an_empty_line() {
    assert_eq!(
        ok(&[Line::empty()], Codepage::Cp437, Linefeed::Crlf, 42),
        hex("1B 40 1B 74 00 0D 0A")
    );
}

/// The feed's own preamble is the library default, left-justified whatever the line says.
#[test]
fn matches_recorded_bytes_for_a_feed_between_centred_lines() {
    let lines = [
        text_line(Align::Center, vec![span("a", bold())]),
        directive_line(Align::Center, Directive::feed(2).unwrap()),
        text_line(Align::Center, vec![span("b", bold())]),
    ];

    assert_eq!(
        ok(&lines, Codepage::Cp858, Linefeed::Lf, 42),
        hex(
            "1B 40 1B 74 13 1B 4D 30 1B 45 01 1D 21 00 1B 2D 30 1B 61 31 1B 33 1E 1D 42 00 61 0A \
             1B 4D 30 1B 45 00 1D 21 00 1B 2D 30 1B 61 30 1B 33 1E 1D 42 00 0A 0A \
             1B 4D 30 1B 45 01 1D 21 00 1B 2D 30 1B 61 31 1B 33 1E 1D 42 00 62 0A"
        )
    );
}

/// A rule ends with a bare LF whatever the device's linefeed policy is.
#[test]
fn matches_recorded_bytes_for_a_rule_under_crlf_and_none() {
    let euro = directive_line(Align::Right, Directive::rule("€".to_string()).unwrap());
    assert_eq!(
        ok(&[euro], Codepage::Cp858, Linefeed::Crlf, 5),
        hex(
            "1B 40 1B 74 13 1B 4D 30 1B 45 00 1D 21 00 1B 2D 30 1B 61 32 1B 33 1E 1D 42 00 \
             D5 D5 D5 D5 D5 0A"
        )
    );

    let dash = directive_line(Align::Left, Directive::rule("-".to_string()).unwrap());
    assert_eq!(
        ok(&[dash], Codepage::Cp858, Linefeed::None, 3),
        hex(
            "1B 40 1B 74 13 1B 4D 30 1B 45 00 1D 21 00 1B 2D 30 1B 61 30 1B 33 1E 1D 42 00 2D 2D 2D 0A"
        )
    );
}

/// The rule leaves plain style in effect, so plain text after it needs no preamble.
#[test]
fn matches_recorded_bytes_for_plain_text_after_a_rule() {
    let lines = [
        directive_line(Align::Left, Directive::rule("-".to_string()).unwrap()),
        text_line(Align::Left, vec![span("x", plain())]),
    ];

    assert_eq!(
        ok(&lines, Codepage::Cp858, Linefeed::Lf, 3),
        hex(
            "1B 40 1B 74 13 1B 4D 30 1B 45 00 1D 21 00 1B 2D 30 1B 61 30 1B 33 1E 1D 42 00 \
             2D 2D 2D 0A 78 0A"
        )
    );
}

#[test]
fn matches_recorded_bytes_for_cuts_and_codepage_tables() {
    assert_eq!(
        ok(
            &[directive_line(Align::Left, Directive::cut(CutMode::Full))],
            Codepage::Cp1252,
            Linefeed::Lf,
            42
        ),
        hex("1B 40 1B 74 10 1D 56 41 00")
    );
    assert_eq!(
        ok(
            &[directive_line(
                Align::Left,
                Directive::cut(CutMode::Partial)
            )],
            Codepage::Iso8859_7,
            Linefeed::Lf,
            42
        ),
        hex("1B 40 1B 74 0F 1D 56 42 00")
    );
}

/// Text and directives on one line: the text, its linefeed, then each directive in order.
#[test]
fn matches_recorded_bytes_for_text_followed_by_directives_on_one_line() {
    let line = Line {
        align: Align::Center,
        wrap: None,
        spans: vec![span("t", plain())],
        fills: Vec::new(),
        directives: vec![qr("q", 4), Directive::drawer(2).unwrap()],
    };

    assert_eq!(
        ok(&[line], Codepage::Cp858, Linefeed::Crlf, 42),
        hex(
            "1B 40 1B 74 13 1B 4D 30 1B 45 00 1D 21 00 1B 2D 30 1B 61 31 1B 33 1E 1D 42 00 74 0D 0A \
             1B 61 31 1D 28 6B 04 00 31 41 30 00 1D 28 6B 03 00 31 43 04 1D 28 6B 03 00 31 45 31 \
             1D 28 6B 04 00 31 50 30 71 1D 28 6B 03 00 31 51 30 1B 70 00 19 FA"
        )
    );
}

#[test]
fn matches_recorded_bytes_for_a_qr_code() {
    assert_eq!(
        ok(
            &[directive_line(Align::Center, qr("x", 3))],
            Codepage::Cp858,
            Linefeed::Lf,
            42
        ),
        hex(
            "1B 40 1B 74 13 1B 61 31 1D 28 6B 04 00 31 41 30 00 1D 28 6B 03 00 31 43 03 \
             1D 28 6B 03 00 31 45 31 1D 28 6B 04 00 31 50 30 78 1D 28 6B 03 00 31 51 30"
        )
    );
}

/// The library declares the length in UTF-16 units and then writes that many bytes of the
/// UTF-8 encoding, so non-ASCII content arrives cut short. Reproduced, not corrected.
#[test]
fn matches_recorded_bytes_for_non_ascii_qr_content() {
    assert_eq!(
        ok(
            &[directive_line(Align::Left, qr("ä€x😀", 16))],
            Codepage::Cp858,
            Linefeed::Lf,
            42
        ),
        hex(
            "1B 40 1B 74 13 1B 61 30 1D 28 6B 04 00 31 41 30 00 1D 28 6B 03 00 31 43 10 \
             1D 28 6B 03 00 31 45 31 1D 28 6B 08 00 31 50 30 C3 A4 E2 82 AC \
             1D 28 6B 03 00 31 51 30"
        )
    );
}

#[test]
fn matches_recorded_bytes_for_pdf417_symbols() {
    let cases = [
        (
            Align::Right,
            Directive::pdf417("AB".to_string(), 2, 3).unwrap(),
            "1B 40 1B 74 13 1B 61 32 1D 28 6B 03 00 30 41 03 1D 28 6B 03 00 30 42 00 \
             1D 28 6B 03 00 30 43 03 1D 28 6B 03 00 30 44 03 1D 28 6B 04 00 30 45 30 32 \
             1D 28 6B 03 00 30 46 00 1D 28 6B 05 00 30 50 30 41 42 1D 28 6B 03 00 30 51 30",
        ),
        (
            Align::Left,
            Directive::pdf417("ä".to_string(), 0, 30).unwrap(),
            "1B 40 1B 74 13 1B 61 30 1D 28 6B 03 00 30 41 1E 1D 28 6B 03 00 30 42 00 \
             1D 28 6B 03 00 30 43 03 1D 28 6B 03 00 30 44 03 1D 28 6B 04 00 30 45 30 30 \
             1D 28 6B 03 00 30 46 00 1D 28 6B 04 00 30 50 30 C3 1D 28 6B 03 00 30 51 30",
        ),
        (
            Align::Left,
            Directive::pdf417("Z".to_string(), 8, 1).unwrap(),
            "1B 40 1B 74 13 1B 61 30 1D 28 6B 03 00 30 41 01 1D 28 6B 03 00 30 42 00 \
             1D 28 6B 03 00 30 43 03 1D 28 6B 03 00 30 44 03 1D 28 6B 04 00 30 45 30 38 \
             1D 28 6B 03 00 30 46 00 1D 28 6B 04 00 30 50 30 5A 1D 28 6B 03 00 30 51 30",
        ),
    ];

    for (align, pdf, expected) in cases {
        assert_eq!(
            ok(
                &[directive_line(align, pdf)],
                Codepage::Cp858,
                Linefeed::Lf,
                42
            ),
            hex(expected)
        );
    }
}

#[test]
fn matches_recorded_bytes_for_every_barcode_symbology() {
    const HEAD: &str = "1B 40 1B 74 13 1D 68 64 1D 77 02 1D 48 30 1D 66 30 1B 61 31 1D 6B";
    let cases = [
        (
            BarcodeSystem::Upca,
            "12345678901",
            "00 31 32 33 34 35 36 37 38 39 30 31 00",
        ),
        (
            BarcodeSystem::Upca,
            "123456789012",
            "00 31 32 33 34 35 36 37 38 39 30 31 32 00",
        ),
        (BarcodeSystem::Upce, "123456", "01 31 32 33 34 35 36 00"),
        (
            BarcodeSystem::Upce,
            "01234567",
            "01 30 31 32 33 34 35 36 37 00",
        ),
        (
            BarcodeSystem::Ean13,
            "123456789012",
            "02 31 32 33 34 35 36 37 38 39 30 31 32 00",
        ),
        (BarcodeSystem::Ean8, "1234567", "03 31 32 33 34 35 36 37 00"),
        (BarcodeSystem::Code39, "FENPOS", "04 46 45 4E 50 4F 53 00"),
        (
            BarcodeSystem::Code39,
            "AB 12$%*+-./",
            "04 41 42 20 31 32 24 25 2A 2B 2D 2E 2F 00",
        ),
        (BarcodeSystem::Itf, "1234", "05 31 32 33 34 00"),
        (BarcodeSystem::Codabar, "A123B", "06 41 31 32 33 42 00"),
        (BarcodeSystem::Codabar, "a1d", "06 61 31 64 00"),
        (BarcodeSystem::Code93, "abc", "48 03 61 62 63"),
        (BarcodeSystem::Code128, "a{b", "49 06 7B 42 61 7B 7B 62"),
    ];

    for (system, content, tail) in cases {
        assert_eq!(
            ok(
                &[directive_line(Align::Center, barcode(system, content))],
                Codepage::Cp858,
                Linefeed::Lf,
                42
            ),
            hex(&format!("{HEAD} {tail} 1B 4A 14")),
            "{system:?} {content}"
        );
    }
}

/// The published patterns mean ASCII digits and capitals and must match the whole input, so each
/// of these is refused with the published pattern text.
#[test]
fn refuses_barcode_content_with_the_library_message() {
    let cases = [
        (
            BarcodeSystem::Code39,
            "ÄB",
            r#"^[\d\p{Upper}\ \$\%\*\+\-\.\/]+$"#,
        ),
        (
            BarcodeSystem::Code39,
            "ab",
            r#"^[\d\p{Upper}\ \$\%\*\+\-\.\/]+$"#,
        ),
        (BarcodeSystem::Upca, "١٢٣٤٥٦٧٨٩٠١", r#"\d{11,12}$"#),
        (BarcodeSystem::Upca, "12345678901\n", r#"\d{11,12}$"#),
        (BarcodeSystem::Itf, "123", r#"^([\d]{2})+$"#),
        (BarcodeSystem::Code93, "ä", r#"^[\x00-\x7F]+$"#),
        (BarcodeSystem::Code128, "ä", r#"^\{[A-C][\x00-\x7F]+$"#),
        (
            BarcodeSystem::Upce,
            "0123456789012",
            r#"^\d{6}$|^0{1}\d{6,7}$|^0{1}\d{10,11}$"#,
        ),
        (BarcodeSystem::Ean13, "12345678901", r#"^\d{12,13}$"#),
        (
            BarcodeSystem::Codabar,
            "E1A",
            r#"^[A-Da-d][\d\$\+\-\.\/\:]*[A-Da-d]$"#,
        ),
    ];

    for (system, content, pattern) in cases {
        let refusal = err(&[directive_line(Align::Center, barcode(system, content))]);
        assert_eq!(
            refusal.message(),
            format!(
                "this printer cannot encode that {} barcode: data must match with \"{pattern}\"",
                system.wire()
            ),
            "{system:?} {content:?}"
        );
    }
}

/// The escaped length is checked before the pattern, and counted in UTF-16 units.
#[test]
fn checks_the_function_b_length_before_the_pattern() {
    let code93 = err(&[directive_line(
        Align::Left,
        barcode(BarcodeSystem::Code93, &"A".repeat(256)),
    )]);
    assert_eq!(
        code93.message(),
        "a CODE93 barcode carries 256 characters once escaped, and its command can declare at most 255"
    );

    let non_ascii = err(&[directive_line(
        Align::Left,
        barcode(BarcodeSystem::Code128, &"ä".repeat(300)),
    )]);
    assert_eq!(
        non_ascii.message(),
        "a CODE128 barcode carries 302 characters once escaped, and its command can declare at most 255"
    );

    let at_bound = ok(
        &[directive_line(
            Align::Left,
            barcode(BarcodeSystem::Code93, &"A".repeat(255)),
        )],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );
    assert!(contains(&at_bound, &[0x1D, 0x6B, 0x48, 0xFF]));
}

/// Function A carries no length byte, so long content passes through with a NUL terminator.
#[test]
fn leaves_function_a_content_unbounded() {
    let output = ok(
        &[directive_line(
            Align::Left,
            barcode(BarcodeSystem::Itf, &"12".repeat(200)),
        )],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    assert_eq!(output.len(), 427);
    assert!(output.ends_with(&[0x00, 0x1B, 0x4A, 0x14]));
}

// -------------------------------------------------------------------------
// Line pitch
// -------------------------------------------------------------------------

/// The pitch every text line advances by, which the server's line budget and preview assume.
const PITCH: &[u8] = &[0x1B, 0x33, 30];

fn feed_dots(dots: u8) -> [u8; 3] {
    [0x1B, 0x4A, dots]
}

/// What follows the dots of a blank raster eight dots wide and `height` dots tall.
fn after_raster(height: u32) -> Vec<u8> {
    let width = 8;
    let dots = vec![0x00; height as usize];
    let output = ok(
        &[directive_line(Align::Left, image(width, height, &dots))],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );
    let header = 8;
    let start = index_of(&output, &[0x1D, b'v', b'0']).expect("a raster command");
    output[start + header + height as usize..].to_vec()
}

/// The printer's own default spacing differs between models, so the pitch is stated outright.
#[test]
fn sets_the_line_pitch_explicitly_instead_of_the_printer_default() {
    let output = render_text("hi", Codepage::Cp858, Linefeed::Lf);

    assert!(contains(&output, PITCH));
    assert!(
        !contains(&output, &[0x1B, 0x32]),
        "ESC 2 is the printer default"
    );
}

#[test]
fn restates_the_pitch_in_a_feeds_preamble() {
    let output = ok(
        &[directive_line(Align::Left, Directive::feed(2).unwrap())],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    assert!(output.ends_with(&[0x1B, 0x33, 30, 0x1D, 0x42, 0x00, 0x0A, 0x0A]));
}

/// A raster advances the paper by exactly its own height, so it is fed on to the next whole
/// line, the same paper the server charged it and the preview drew it on.
#[test]
fn feeds_a_raster_on_to_the_next_whole_line() {
    assert_eq!(after_raster(24), feed_dots(6));
    assert_eq!(after_raster(1), feed_dots(29));
    assert_eq!(after_raster(31), feed_dots(29));
    assert_eq!(after_raster(59), feed_dots(1));
}

#[test]
fn feeds_nothing_after_a_raster_that_ends_on_a_whole_line() {
    assert_eq!(after_raster(30), Vec::<u8>::new());
    assert_eq!(after_raster(90), Vec::<u8>::new());
}

/// A barcode is always 100 dots tall, so it is always fed the 20 dots to the next whole line.
#[test]
fn feeds_a_barcode_on_to_the_next_whole_line() {
    let output = ok(
        &[directive_line(
            Align::Left,
            barcode(BarcodeSystem::Code39, "FENPOS"),
        )],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    assert!(output.ends_with(&feed_dots(20)));
}

// -------------------------------------------------------------------------
// Spacing a job asks for around a block
// -------------------------------------------------------------------------

fn spaced(directive: Directive, before: u16, after: Option<u16>) -> Directive {
    directive.with_spacing(Spacing {
        before,
        after,
        left: 0,
        right: 0,
    })
}

fn render_one(directive: Directive) -> Vec<u8> {
    ok(
        &[directive_line(Align::Left, directive)],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    )
}

#[test]
fn feeds_before_and_after_a_raster_by_what_the_job_asked() {
    assert_eq!(
        render_one(spaced(image(8, 2, &[0xFF, 0x00]), 12, Some(5))),
        hex("1B 40 1B 74 13 1B 4A 0C 1B 61 30 1D 76 30 00 01 00 02 00 FF 00 1B 4A 05")
    );
}

/// A stated feed after the block replaces the rounding, which is how less than a whole line
/// below it is possible at all.
#[test]
fn feeds_nothing_after_a_raster_when_the_job_asks_for_none() {
    assert_eq!(
        render_one(spaced(image(8, 2, &[0xFF, 0x00]), 0, Some(0))),
        hex("1B 40 1B 74 13 1B 61 30 1D 76 30 00 01 00 02 00 FF 00")
    );
}

/// With no feed after it stated, the block still ends on a whole line, counted from the top of
/// the feed before it.
#[test]
fn rounds_a_raster_with_a_feed_before_it_to_the_next_whole_line() {
    let output = render_one(spaced(image(8, 2, &[0xFF, 0x00]), 12, None));

    assert!(output.ends_with(&feed_dots(16)), "{output:02X?}");
}

/// `ESC J` carries one byte, so a longer advance is sent as several.
#[test]
fn splits_an_advance_longer_than_one_command_can_carry() {
    let output = render_one(spaced(image(8, 1, &[0xFF]), 300, Some(510)));

    assert!(contains(
        &output,
        &[0x1B, 0x4A, 0xFF, 0x1B, 0x4A, 0x2D, 0x1B, 0x61]
    ));
    assert!(output.ends_with(&[0x1B, 0x4A, 0xFF, 0x1B, 0x4A, 0xFF]));
}

/// A QR code and a PDF417 are never rounded, so with no feed after them stated nothing follows.
#[test]
fn feeds_around_a_qr_code_only_what_the_job_asked() {
    let plain = render_one(qr("x", 6));
    assert!(!contains(&plain, &[0x1B, 0x4A]));

    let output = render_one(spaced(qr("x", 6), 9, Some(21)));
    let print = [0x1D, 0x28, 0x6B, 0x03, 0x00, 0x31, 0x51, 0x30];
    assert!(contains(
        &output,
        &[0x1B, 0x40, 0x1B, 0x74, 0x13, 0x1B, 0x4A, 0x09, 0x1B, 0x61]
    ));
    assert!(output.ends_with(&[&print[..], &feed_dots(21)[..]].concat()));

    let pdf = Directive::pdf417("x".to_string(), 1, 3).unwrap();
    assert!(!contains(&render_one(pdf.clone()), &[0x1B, 0x4A]));
    assert!(render_one(spaced(pdf, 0, Some(7))).ends_with(&feed_dots(7)));
}

#[test]
fn feeds_after_a_barcode_what_the_job_asked_instead_of_the_rounding() {
    let output = render_one(spaced(barcode(BarcodeSystem::Code39, "FENPOS"), 0, Some(3)));
    assert!(output.ends_with(&[0x00, 0x1B, 0x4A, 0x03]), "{output:02X?}");
}

/// The print area is narrowed with `GS L` and `GS W`, which `ESC a` then justifies inside, and
/// put back to the whole paper as soon as the block is printed.
#[test]
fn insets_a_block_by_narrowing_the_print_area_and_restores_it() {
    let inset = qr("x", 6).with_spacing(Spacing {
        before: 0,
        after: None,
        left: 24,
        right: 36,
    });
    let output = ok(
        &[directive_line(Align::Center, inset), bold_line("a")],
        Codepage::Cp858,
        Linefeed::Lf,
        42,
    );

    // 42 columns are 504 dots: 504 - 24 - 36 = 444 = 0x01BC. A print area wider than the
    // paper is clamped by the printer to all of it, which is its default.
    let narrow = [
        0x1D, 0x4C, 0x18, 0x00, 0x1D, 0x57, 0xBC, 0x01, 0x1B, 0x61, 0x31,
    ];
    let restore = [0x1D, 0x4C, 0x00, 0x00, 0x1D, 0x57, 0xFF, 0xFF];
    let at = index_of(&output, &narrow).expect("the narrowed area before the symbol");
    let back = index_of(&output, &restore).expect("the whole paper after the symbol");
    let print = index_of(&output, &[0x1D, 0x28, 0x6B, 0x03, 0x00, 0x31, 0x51, 0x30]).unwrap();
    assert!(at < print && print < back);
    assert!(back < index_of(&output, &[b'a', 0x0A]).unwrap());
}

#[test]
fn leaves_the_print_area_alone_when_nothing_is_inset() {
    for directive in [
        qr("x", 6),
        barcode(BarcodeSystem::Code39, "FENPOS"),
        image(8, 1, &[0xFF]),
    ] {
        let output = render_one(spaced(directive, 4, Some(4)));
        assert!(!contains(&output, &[0x1D, 0x4C]), "{output:02X?}");
        assert!(!contains(&output, &[0x1D, 0x57]), "{output:02X?}");
    }
}

#[test]
fn insets_an_image_and_a_barcode_the_same_way() {
    let inset = Spacing {
        before: 0,
        after: None,
        left: 12,
        right: 0,
    };
    for directive in [
        image(8, 1, &[0xFF]).with_spacing(inset),
        barcode(BarcodeSystem::Code39, "FENPOS").with_spacing(inset),
    ] {
        let output = render_one(directive);
        // 504 - 12 = 492 = 0x01EC.
        assert!(contains(
            &output,
            &[0x1D, 0x4C, 0x0C, 0x00, 0x1D, 0x57, 0xEC, 0x01]
        ));
        assert!(contains(
            &output,
            &[0x1D, 0x4C, 0x00, 0x00, 0x1D, 0x57, 0xFF, 0xFF]
        ));
    }
}

#[test]
fn matches_recorded_bytes_for_images() {
    assert_eq!(
        ok(
            &[directive_line(
                Align::Center,
                image(9, 3, &[0x80, 0x00, 0x80, 0x00, 0x80, 0x00])
            )],
            Codepage::Cp858,
            Linefeed::Lf,
            42
        ),
        hex("1B 40 1B 74 13 1B 61 31 1D 76 30 00 02 00 03 00 80 00 80 00 80 00 1B 4A 1B")
    );
    assert_eq!(
        ok(
            &[directive_line(Align::Right, image(16, 2, &ASYMMETRIC_DOTS))],
            Codepage::Cp858,
            Linefeed::Lf,
            42
        ),
        hex("1B 40 1B 74 13 1B 61 32 1D 76 30 00 02 00 02 00 80 01 00 FF 1B 4A 1C")
    );
}

/// The library rebuilds the raster dot by dot from the image's width, so a set bit in a
/// row's padding never reaches the printer.
#[test]
fn clears_set_bits_in_the_padding() {
    assert_eq!(
        ok(
            &[directive_line(
                Align::Left,
                image(9, 2, &[0xFF, 0xFF, 0x00, 0x7F])
            )],
            Codepage::Cp858,
            Linefeed::Lf,
            42
        ),
        hex("1B 40 1B 74 13 1B 61 30 1D 76 30 00 02 00 02 00 FF 80 00 00 1B 4A 1C")
    );
    assert_eq!(
        ok(
            &[directive_line(Align::Left, image(3, 1, &[0xFF]))],
            Codepage::Cp858,
            Linefeed::Lf,
            42
        ),
        hex("1B 40 1B 74 13 1B 61 30 1D 76 30 00 01 00 01 00 E0 1B 4A 1D")
    );
}

#[test]
fn matches_recorded_bytes_for_a_drawer_pulse_between_bold_lines() {
    let lines = [
        bold_line("a"),
        directive_line(Align::Left, Directive::drawer(2).unwrap()),
        bold_line("b"),
    ];

    assert_eq!(
        ok(&lines, Codepage::Cp858, Linefeed::Lf, 42),
        hex(
            "1B 40 1B 74 13 1B 4D 30 1B 45 01 1D 21 00 1B 2D 30 1B 61 30 1B 33 1E 1D 42 00 61 0A \
             1B 70 00 19 FA 62 0A"
        )
    );
}

/// A code point the table lacks becomes one `?`, a surrogate pair included.
#[test]
fn matches_recorded_bytes_for_unmappable_text() {
    assert_eq!(
        render_text("a😀b€", Codepage::Cp437, Linefeed::None),
        hex(
            "1B 40 1B 74 00 1B 4D 30 1B 45 00 1D 21 00 1B 2D 30 1B 61 30 1B 33 1E 1D 42 00 61 3F 62 3F"
        )
    );
}

/// Fills are resolved into spans before rendering, so any left on a line are not drawn.
#[test]
fn ignores_unresolved_fills() {
    let line = Line {
        align: Align::Left,
        wrap: None,
        spans: vec![span("a", plain())],
        fills: vec![Fill::new(1, ".".to_string(), plain(), 2).unwrap()],
        directives: Vec::new(),
    };

    assert_eq!(
        ok(&[line], Codepage::Cp858, Linefeed::Lf, 42),
        hex("1B 40 1B 74 13 1B 4D 30 1B 45 00 1D 21 00 1B 2D 30 1B 61 30 1B 33 1E 1D 42 00 61 0A")
    );
}

// -------------------------------------------------------------------------
// Refusals that only a hand-built directive can reach
// -------------------------------------------------------------------------

#[test]
fn refuses_a_qr_module_size_the_command_cannot_take() {
    let refusal = err(&[directive_line(
        Align::Left,
        Directive::Qr {
            content: "x".to_string(),
            size: 17,
            spacing: Spacing::DEFAULT,
        },
    )]);

    assert_eq!(
        refusal.message(),
        "this printer cannot encode that QR code: size must be between 1 and 16"
    );
}

#[test]
fn refuses_pdf417_settings_the_command_cannot_take() {
    let columns = err(&[directive_line(
        Align::Left,
        Directive::Pdf417 {
            content: "x".to_string(),
            error_level: 9,
            columns: 31,
            spacing: Spacing::DEFAULT,
        },
    )]);
    assert_eq!(
        columns.message(),
        "this printer cannot encode that PDF417 symbol: numberOfColumns must be between 0 and 30"
    );

    let level = err(&[directive_line(
        Align::Left,
        Directive::Pdf417 {
            content: "x".to_string(),
            error_level: 9,
            columns: 3,
            spacing: Spacing::DEFAULT,
        },
    )]);
    assert_eq!(
        level.message(),
        "this printer cannot encode that PDF417 symbol: PDF417 error level must be 0..8, got 9"
    );
}

#[test]
fn displays_the_message_and_is_an_error() {
    let refusal = err(&[directive_line(
        Align::Left,
        barcode(BarcodeSystem::Ean8, "x"),
    )]);

    let as_error: &dyn std::error::Error = &refusal;
    assert_eq!(as_error.to_string(), refusal.message());
}
