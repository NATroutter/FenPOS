//! The test page for every codepage at every bundled paper width, against recorded bytes.

mod support;

use fenpos_agent::print::compiler::compile;
use fenpos_agent::print::synced::SyncedImages;
use fenpos_agent::print::{images, test_page};
use support::fixtures;

const EXPECTED_CASES: usize = 39;

#[test]
fn prints_the_test_page_to_the_recorded_bytes() {
    let cases = fixtures::load("test_page.json");
    assert_eq!(cases.len(), EXPECTED_CASES, "test_page.json changed size");

    let mut failures = Vec::new();
    for case in &cases {
        let name = case["device"].as_str().expect("device");
        let columns = case["columns"].as_u64().expect("columns") as u16;
        let codepage_name = case["codepage"].as_str().expect("codepage");
        let label = format!("{codepage_name} at {columns} columns");

        let device = fixtures::device(name, columns, fixtures::codepage(codepage_name));
        let resolver = images::for_device(&device, &SyncedImages::default());
        let body = test_page::body_for(&device, &resolver);

        match compile(&body, &device, &resolver) {
            Err(error) => failures.push(format!(
                "{label}: refused with {} \"{}\"",
                error.code, error.message
            )),
            Ok(job) => {
                let expected = fixtures::hex_decode(case["hex"].as_str().expect("hex"));
                if let Some(diff) = fixtures::difference(&expected, &job.payload) {
                    failures.push(format!("{label}: {diff}"));
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "{} of {} test page cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}
