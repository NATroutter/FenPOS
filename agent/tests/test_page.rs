//! The page's whole purpose is that it prints, on a device with a bundled logo and on one whose
//! paper width nothing was bundled for.

mod support;

use fenpos_agent::device::settings::{Device, LimitSettings, PrintSettings};
use fenpos_agent::enums::{Codepage, Linefeed, UnsupportedPolicy};
use fenpos_agent::markup::images::{ImageResolver, NoImages};
use fenpos_agent::print::{bundled, compiler, test_page};

/// The logo line, exactly as the page writes it.
const LOGO_LINE: &str = "<align to=center><image>fenpos</image></align>";

/// A 58mm printer: the narrowest paper, and so the tightest fit for the symbols.
fn device() -> Device {
    Device {
        name: "kitchen".to_string(),
        serial: support::fixtures::unit_serial(),
        print: PrintSettings::new(
            32,
            Codepage::Cp858,
            UnsupportedPolicy::Reject,
            true,
            Linefeed::Lf,
        )
        .unwrap(),
        limits: LimitSettings {
            max_line_chars: 200,
            max_total_chars: 4000,
            max_output_lines: 200,
            max_queue_depth: 100,
        },
        paused: false,
    }
}

/// The page's lines as the compile pipeline will see them, read back out of the JSON body and
/// split on the newline that joined them.
fn elements(images: &dyn ImageResolver) -> Vec<String> {
    let body: serde_json::Value =
        serde_json::from_str(&test_page::body_for(&device(), images)).expect("JSON body");
    body["data"]
        .as_str()
        .expect("data is a string")
        .split('\n')
        .map(str::to_string)
        .collect()
}

#[test]
fn compiles_on_a_device() {
    let images = bundled::for_device(&device());

    let job = compiler::compile(&test_page::body_for(&device(), &images), &device(), &images)
        .expect("the test page compiles");

    assert!(!job.payload.is_empty());
}

/// The case a device on unbundled paper is always in. A diagnostic that fails for a reason having
/// nothing to do with the printer is worse than one that prints one block fewer.
#[test]
fn compiles_when_the_logo_cannot_be_resolved() {
    let job = compiler::compile(
        &test_page::body_for(&device(), &NoImages),
        &device(),
        &NoImages,
    )
    .expect("the test page compiles");

    assert!(!job.payload.is_empty());
}

#[test]
fn prints_the_logo_only_when_it_resolves() {
    assert!(
        elements(&bundled::for_device(&device())).contains(&LOGO_LINE.to_string()),
        "a 32-column device has a bundled logo and should print it"
    );
    assert!(
        elements(&NoImages)
            .iter()
            .all(|line| !line.contains("<image")),
        "nothing resolves, so no <image> tag should be written"
    );
}

#[test]
fn prints_each_of_the_symbol_blocks() {
    let lines = elements(&NoImages);

    assert!(
        lines.contains(&"<align to=center><qr>https://natroutter.fi</qr></align>".to_string()),
        "no QR code"
    );
    assert!(
        lines.contains(
            &"<align to=center><barcode type=CODE39>FENPOS</barcode></align>".to_string()
        ),
        "no barcode"
    );
    assert!(
        lines.contains(&"<align to=center><pdf417>FENPOS TEST</pdf417></align>".to_string()),
        "no PDF417 symbol"
    );
}

/// A diagnostic print must not pop the cash drawer.
#[test]
fn never_opens_the_cash_drawer() {
    assert!(
        elements(&NoImages)
            .iter()
            .all(|line| !line.contains("drawer"))
    );
}

#[test]
fn keeps_the_ruler_exactly_as_wide_as_the_paper() {
    assert!(
        elements(&NoImages).contains(&"....+....1....+....2....+....3..".to_string()),
        "a 32-column ruler should end two dots past the third ten"
    );
}

#[test]
fn names_the_device_and_its_settings() {
    let lines = elements(&NoImages);

    assert!(lines.contains(&"Device:   kitchen".to_string()));
    assert!(lines.contains(&"Codepage: CP858".to_string()));
    assert!(lines.contains(&"Columns:  32".to_string()));
}

#[test]
fn samples_only_what_the_codepage_can_print() {
    let cp437 = Device {
        print: PrintSettings::local(32, Codepage::Cp437).unwrap(),
        ..device()
    };
    let body: serde_json::Value =
        serde_json::from_str(&test_page::body_for(&cp437, &NoImages)).unwrap();
    let data = body["data"].as_str().unwrap();

    assert!(data.contains("ÄÖÅäöå"));
    assert!(!data.contains('€'), "CP437 has no euro sign");
    assert!(data.contains("ABC abc 123 .,:;!? #%&*()[] +-=/"));
}
