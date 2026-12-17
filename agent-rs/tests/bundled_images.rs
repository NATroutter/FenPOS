//! A bundled raster resolves only at the width it was dithered for, and only under its own name.
//! Accepting a near width would mean resampling dots that are already black and white, and
//! answering for any other name would let the bundled logo stand in front of an operator's asset.

mod support;

use fenpos_agent::device::settings::{Device, LimitSettings, PrintSettings};
use fenpos_agent::enums::{Codepage, Linefeed, UnsupportedPolicy};
use fenpos_agent::markup::images::ImageResolver;
use fenpos_agent::print::bundled;

/// The three widths the generator bundles, as the column counts that produce them.
const BUNDLED_COLUMNS: [u16; 3] = [32, 42, 48];

fn device(columns: u16) -> Device {
    Device {
        name: "kitchen".to_string(),
        serial: support::fixtures::unit_serial(),
        print: PrintSettings::new(
            columns,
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
fn resolves_the_logo_at_a_width_it_was_dithered_for() {
    let logo = bundled::for_device(&device(32))
        .resolve(bundled::NAME, 100)
        .expect("the 384-dot logo should be bundled");

    assert_eq!(logo.width_dots(), 384);
    assert_eq!(
        logo.packed().len(),
        (logo.width_dots() as usize).div_ceil(8) * logo.height_dots() as usize
    );
}

#[test]
fn bundles_every_width_it_claims_to() {
    for columns in BUNDLED_COLUMNS {
        let found = bundled::for_device(&device(columns))
            .resolve(bundled::NAME, 100)
            .unwrap_or_else(|| panic!("no bundled logo for {columns} columns"));

        assert_eq!(found.width_dots(), columns * 12);
    }
}

/// 33 columns is 396 dots, four more than the 384 that is bundled. Answering with the 384-dot
/// raster and letting it be stretched is what this refuses.
#[test]
fn refuses_a_width_it_was_not_dithered_for() {
    assert!(
        bundled::for_device(&device(33))
            .resolve(bundled::NAME, 100)
            .is_none()
    );
}

/// Half of a 32-column paper is 192 dots, which is not a width the logo was dithered at.
#[test]
fn refuses_a_fraction_of_the_paper() {
    assert!(
        bundled::for_device(&device(32))
            .resolve(bundled::NAME, 50)
            .is_none()
    );
}

/// The bundled logo must never stand in front of an operator's own asset. Java also passed a
/// null name, which a Rust `&str` cannot be.
#[test]
fn refuses_every_other_name() {
    let images = bundled::for_device(&device(32));

    assert!(images.resolve("fenpos-logo", 100).is_none());
    assert!(images.resolve("logo", 100).is_none());
    assert!(images.resolve("", 100).is_none());
}

#[test]
fn looks_a_raster_up_by_exact_width_in_dots() {
    for width in [384u16, 504, 576] {
        let image = bundled::raster(bundled::NAME, width).expect("bundled width");
        assert_eq!(image.width_dots(), width);
        assert!(image.height_dots() > 0);
    }
    assert!(bundled::raster(bundled::NAME, 383).is_none());
    assert!(bundled::raster("logo", 384).is_none());
}
