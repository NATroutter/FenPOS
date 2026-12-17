//! One resolver answers for both the images the server synced and the one the agent ships, so the
//! test page's presence check and the compile that follows it ask the same question of the same
//! object.

mod support;

use fenpos_agent::device::settings::{Device, LimitSettings, PrintSettings};
use fenpos_agent::enums::{Codepage, Linefeed, UnsupportedPolicy};
use fenpos_agent::markup::images::ImageResolver;
use fenpos_agent::markup::model::Image;
use fenpos_agent::print::synced::SyncedImages;
use fenpos_agent::print::{bundled, images};

/// The paper the test device prints on: 32 columns of twelve dots.
const PAPER_DOTS: u16 = 384;

/// A single inked row, the smallest raster a 384-dot lookup can legally hold.
fn one_row() -> Vec<u8> {
    let mut row = vec![0u8; PAPER_DOTS as usize / 8];
    row[0] = 0x80;
    row
}

fn holding(name: &str) -> SyncedImages {
    let image = Image::new(PAPER_DOTS as u32, 1, one_row()).unwrap();
    SyncedImages::new([(name.to_string(), image)])
}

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

#[test]
fn resolves_a_synced_asset() {
    let synced = holding("receipt-logo");

    let found = images::for_device(&device(), &synced)
        .resolve("receipt-logo", 100)
        .expect("the synced asset");

    assert_eq!(found.packed(), one_row().as_slice());
}

#[test]
fn resolves_the_bundled_logo() {
    let found = images::for_device(&device(), &SyncedImages::default())
        .resolve(bundled::NAME, 100)
        .expect("the bundled logo");

    assert_eq!(found.width_dots(), PAPER_DOTS);
}

/// A synced raster under the reserved name does not displace the bundled one. The server refuses
/// to create an asset under that name, so this is the second lock rather than the first.
#[test]
fn prefers_the_bundled_logo_over_anything_synced_under_its_name() {
    let synced = holding(bundled::NAME);

    let found = images::for_device(&device(), &synced)
        .resolve(bundled::NAME, 100)
        .expect("the bundled logo");

    assert_eq!(
        found.height_dots(),
        PAPER_DOTS,
        "the one-row impostor from the link won over the bundled logo"
    );
}

#[test]
fn holds_nothing_else() {
    let images = images::for_device(&device(), &SyncedImages::default());

    assert!(images.resolve("never-uploaded", 100).is_none());
}

#[test]
fn looks_a_synced_image_up_by_the_width_it_prints_at() {
    let synced = holding("receipt-logo");

    assert!(synced.get("receipt-logo", PAPER_DOTS).is_some());
    assert!(synced.get("receipt-logo", 192).is_none());
    assert!(
        images::for_device(&device(), &synced)
            .resolve("receipt-logo", 50)
            .is_none()
    );
}

#[test]
fn builds_from_plain_raster_entries() {
    let synced = SyncedImages::from_rasters([("receipt-logo", PAPER_DOTS as u32, 1, one_row())])
        .expect("a whole raster");
    assert_eq!(synced.len(), 1);
    assert!(synced.get("receipt-logo", PAPER_DOTS).is_some());

    assert!(SyncedImages::from_rasters([("short", PAPER_DOTS as u32, 2, one_row())]).is_err());
}
