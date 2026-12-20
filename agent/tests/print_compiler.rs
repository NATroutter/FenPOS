//! The stage that turns a console request body into a printable payload or an error a caller can
//! act on.

mod support;

use fenpos_agent::device::settings::{Device, LimitSettings, PrintSettings};
use fenpos_agent::encoding::codepage;
use fenpos_agent::enums::{Codepage, Linefeed, UnsupportedPolicy};
use fenpos_agent::markup::images::{ImageResolver, NoImages};
use fenpos_agent::markup::model::Image;
use fenpos_agent::print::CompiledJob;
use fenpos_agent::print::compiler::{PrintRequestError, compile};

fn device_with(columns: u16, default_wrap: bool, limits: LimitSettings) -> Device {
    Device {
        name: "kitchen".to_string(),
        serial: support::fixtures::unit_serial(),
        print: PrintSettings::new(
            columns,
            Codepage::Cp858,
            UnsupportedPolicy::Reject,
            default_wrap,
            Linefeed::Lf,
        )
        .unwrap(),
        limits,
        paused: false,
    }
}

const TINY_LIMITS: LimitSettings = LimitSettings {
    max_line_chars: 20,
    max_total_chars: 50,
    max_output_lines: 3,
    max_queue_depth: 100,
};

/// A deliberately tiny device, so limits can be crossed with readable inputs.
fn device() -> Device {
    device_with(10, true, TINY_LIMITS)
}

/// The ten-column device with room for a tagged line: the tiny one caps a line at twenty
/// characters, which a tag plus its text exceeds before wrapping is ever reached.
fn wrapping_device(default_wrap: bool) -> Device {
    device_with(
        10,
        default_wrap,
        LimitSettings {
            max_line_chars: 60,
            max_total_chars: 200,
            max_output_lines: 6,
            max_queue_depth: 100,
        },
    )
}

/// The tiny device narrowed, to prove a fill reads the columns it is given.
fn narrow_device() -> Device {
    device_with(6, true, TINY_LIMITS)
}

/// Builds a request body by joining lines with a newline.
fn data(lines: &[&str]) -> String {
    serde_json::json!({ "data": lines.join("\n") }).to_string()
}

fn compiled(body: &str) -> CompiledJob {
    compile(body, &device(), &NoImages).expect("compiles")
}

fn error(body: &str) -> PrintRequestError {
    match compile(body, &device(), &NoImages) {
        Ok(_) => panic!("expected {body} to be refused"),
        Err(error) => error,
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn compiles_a_valid_request_into_a_payload() {
    let job = compiled(&data(&["Kahvi 2.50", "<bold>Yht</bold>"]));

    assert_eq!(job.lines, 2);
    assert!(job.bytes() > 0);
    assert!(!job.payload.is_empty());
}

#[test]
fn rejects_malformed_json() {
    assert_eq!(error("{\"data\": [").code, "invalid_json");
}

#[test]
fn rejects_body_that_is_not_an_object() {
    assert_eq!(error("[1,2,3]").code, "invalid_json");
}

#[test]
fn rejects_missing_data() {
    assert_eq!(error("{}").code, "missing_field");
}

/// An array of lines is an older shape of `data`. It is refused with a message pointing at the
/// current shape rather than the generic "must be a string".
#[test]
fn rejects_the_deprecated_array_shape() {
    let thrown = error("{\"data\": [\"one line\"]}");

    assert_eq!(thrown.code, "invalid_type");
    assert!(thrown.message.contains("no longer an array of lines"));
}

#[test]
fn rejects_data_that_is_not_a_string() {
    assert_eq!(error("{\"data\": 42}").code, "invalid_type");
}

#[test]
fn rejects_unknown_linefeed() {
    assert_eq!(
        error("{\"data\": \"x\", \"linefeed\": \"CR\"}").code,
        "invalid_linefeed"
    );
}

#[test]
fn rejects_a_line_longer_than_the_limit() {
    let long = "a".repeat(21);
    let thrown = error(&data(&["ok", &long]));

    assert_eq!(thrown.code, "line_too_long");
    assert_eq!(thrown.line, Some(2));
}

#[test]
fn rejects_total_text_larger_than_the_limit() {
    let line = "a".repeat(20);
    assert_eq!(error(&data(&[&line, &line, &line])).code, "text_too_large");
}

/// Wrapping multiplies lines, so the cap has to apply afterwards. Each line here is within every
/// input limit but wraps to two at width 10, so only the post-wrap count catches it.
#[test]
fn rejects_too_many_lines_after_wrapping() {
    let thrown = error(&data(&["ab ab ab ab", "cd cd cd cd"]));

    assert_eq!(thrown.code, "too_many_output_lines");
}

#[test]
fn reports_markup_error_with_line_and_column() {
    let thrown = error(&data(&["ok", "a <blink>b</blink>"]));

    assert_eq!(thrown.code, "unknown_tag");
    assert_eq!(thrown.line, Some(2));
    assert_eq!(thrown.column, Some(3));
}

#[test]
fn reports_unsupported_character_with_everything_needed_to_fix_it() {
    let thrown = error(&data(&["ok", "Hello 😎"]));

    assert_eq!(thrown.code, "unsupported_character");
    assert_eq!(thrown.line, Some(2));
    assert_eq!(thrown.column, Some(7));
    assert_eq!(thrown.character.as_deref(), Some("😎"));
    assert_eq!(thrown.codepage, Some(Codepage::Cp858));
}

#[test]
fn reports_control_character_with_position() {
    let thrown = error(&data(&["a\tb"]));

    assert_eq!(thrown.code, "control_character");
    assert_eq!(thrown.line, Some(1));
    assert_eq!(thrown.column, Some(2));
}

#[test]
fn wraps_by_default_according_to_the_device_width() {
    let job = compiled(&data(&[&"ab ".repeat(4)]));

    assert_eq!(job.lines, 2, "11 columns of text should wrap at width 10");
}

/// Proves the fill resolver is wired into the pipeline, which a line count cannot: an unfilled
/// "ab" is one line too.
#[test]
fn pads_a_fill_to_the_devices_width() {
    let job = compiled(&data(&["a<fill>b"]));

    let expected = codepage::encode(Codepage::Cp858, &format!("a{}b", " ".repeat(8)));
    assert!(
        contains(&job.payload, &expected),
        "the payload should carry the padded row"
    );
}

/// A filled line is exactly the paper's width and the wrapper breaks on more than that, so it
/// survives whole on a device that wraps by default.
#[test]
fn does_not_wrap_a_line_it_filled() {
    assert_eq!(compiled(&data(&["a<fill>b"])).lines, 1);
}

#[test]
fn fills_the_same_markup_differently_for_a_narrower_device() {
    let job = compile(&data(&["a<fill>b"]), &narrow_device(), &NoImages).unwrap();

    let expected = codepage::encode(Codepage::Cp858, &format!("a{}b", " ".repeat(4)));
    assert!(
        contains(&job.payload, &expected),
        "the payload should carry the padded row at the narrower width"
    );
}

/// A request that is both oversized and malformed is refused for the cheaper reason, without
/// parsing the markup first.
#[test]
fn checks_limits_before_parsing_content() {
    let too_long = format!("{}<blink>", "a".repeat(21));
    assert_eq!(error(&data(&[&too_long])).code, "line_too_long");
}

#[test]
fn leaves_a_nowrap_line_intact_while_neighbours_wrap() {
    let job = compile(
        &data(&["ab ab ab ab", "<nowrap>ab ab ab ab</nowrap>"]),
        &wrapping_device(true),
        &NoImages,
    )
    .unwrap();

    assert_eq!(job.lines, 3);
}

#[test]
fn wraps_a_wrap_line_when_the_device_default_is_off() {
    let job = compile(
        &data(&["<wrap>ab ab ab ab</wrap>"]),
        &wrapping_device(false),
        &NoImages,
    )
    .unwrap();

    assert_eq!(job.lines, 2);
}

#[test]
fn follows_the_device_default_when_no_tag_is_present() {
    let body = data(&["ab ab ab ab"]);
    assert_eq!(
        compile(&body, &wrapping_device(false), &NoImages)
            .unwrap()
            .lines,
        1
    );
    assert_eq!(
        compile(&body, &wrapping_device(true), &NoImages)
            .unwrap()
            .lines,
        2
    );
}

#[test]
fn rejects_the_removed_wrap_field() {
    let failure = error("{\"data\":\"x\",\"wrap\":false}");

    assert_eq!(failure.code, "unknown_field");
    assert!(failure.message.contains("<nowrap>"));
}

#[test]
fn rejects_a_misspelled_field() {
    assert_eq!(
        error("{\"data\":\"x\",\"linefeeed\":\"LF\"}").code,
        "unknown_field"
    );
}

/// The unknown-field check runs before `data` is read, so a body that is both shape-invalid and
/// carrying an unknown key is refused for the key, as the server's compiler does.
#[test]
fn rejects_the_removed_wrap_field_even_without_data() {
    assert_eq!(error("{\"wrap\":false}").code, "unknown_field");
}

/// The first unknown key named is the first one written, not the first alphabetically.
#[test]
fn names_the_first_unknown_field_in_document_order() {
    let failure = error("{\"zeta\":1,\"alpha\":2,\"data\":\"x\"}");

    assert_eq!(
        failure.message,
        "Unknown field 'zeta'; this request accepts 'data' and 'linefeed'"
    );
}

/// An empty body holds no object, so it is refused as one that is not an object.
#[test]
fn reads_an_empty_body_as_something_other_than_an_object() {
    for body in ["", "  \n"] {
        let failure = error(body);
        assert_eq!(failure.code, "invalid_json");
        assert_eq!(failure.message, "Body must be a JSON object");
    }
}

#[test]
fn takes_the_linefeed_from_the_body_or_the_device() {
    let lf = compiled(&data(&["x"]));
    let crlf = compiled("{\"data\":\"x\",\"linefeed\":\" crlf \"}");

    assert!(lf.payload.ends_with(b"x\n"));
    assert!(crlf.payload.ends_with(b"x\r\n"));
}

#[test]
fn measures_lines_in_utf16_code_units() {
    // Ten astral characters are twenty UTF-16 units, exactly the limit, and one more is over it.
    let at_limit = "😎".repeat(10);
    let over = format!("{at_limit}a");

    assert_eq!(error(&data(&[&at_limit])).code, "unsupported_character");
    assert_eq!(error(&data(&[&over])).code, "line_too_long");
}

/// A resolver holding a one-dot `logo` at any printed width.
fn logo() -> impl ImageResolver {
    |name: &str, _width: u8| (name == "logo").then(|| Image::new(1, 1, vec![0x80u8]).unwrap())
}

#[test]
fn refuses_room_beside_a_symbol_that_leaves_none_of_the_paper() {
    // Ten columns are 120 dots, all of which 60 a side takes.
    let failure = compile(
        &data(&["x", "<qr margin=0,60>x</qr>"]),
        &wrapping_device(true),
        &NoImages,
    )
    .unwrap_err();

    assert_eq!(failure.code, "invalid_attribute");
    assert_eq!(failure.line, Some(2));
    assert_eq!(
        failure.message,
        "This <qr> takes 120 dots of room beside it, which leaves nothing of the 120 dots this \
         device's paper has. Take room off its sides."
    );
    assert!(
        compile(
            &data(&["<qr margin=0,59>x</qr>"]),
            &wrapping_device(true),
            &NoImages
        )
        .is_ok()
    );
}

#[test]
fn refuses_room_beside_an_image_that_leaves_none_of_the_paper() {
    let failure = compile(
        &data(&["<image pad=0,60>logo</image>"]),
        &wrapping_device(true),
        &logo(),
    )
    .unwrap_err();

    assert_eq!(failure.code, "invalid_attribute");
    assert!(failure.message.starts_with("This <image> takes 120 dots"));
}

#[test]
fn feeds_around_a_console_image_but_never_narrows_the_print_area_for_it() {
    let job = compile(
        &data(&["<image margin=6,24>logo</image>"]),
        &wrapping_device(true),
        &logo(),
    )
    .unwrap();

    assert!(contains(&job.payload, &[0x1B, 0x4A, 6]));
    assert!(!contains(&job.payload, &[0x1D, 0x4C]));
}

#[test]
fn reports_a_symbol_the_encoder_refuses_as_a_bad_argument() {
    let body = data(&["<barcode type=ITF>12345</barcode>"]);
    let wide = device_with(
        32,
        true,
        LimitSettings {
            max_line_chars: 200,
            max_total_chars: 4000,
            max_output_lines: 200,
            max_queue_depth: 100,
        },
    );

    let failure = compile(&body, &wide, &NoImages).unwrap_err();
    assert_eq!(failure.code, "invalid_tag_argument");
    assert_eq!(failure.line, None);
}
