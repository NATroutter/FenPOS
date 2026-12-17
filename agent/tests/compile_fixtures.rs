//! Byte parity with the Java compile path: every body in `compile.json` compiles to the same
//! payload and line count, or is refused with the same code and message.

mod support;

use fenpos_agent::print::compiler::compile;
use fenpos_agent::print::images;
use fenpos_agent::print::synced::SyncedImages;
use support::fixtures;

const EXPECTED_CASES: usize = 94;

#[test]
fn compiles_every_body_as_the_java_agent_did() {
    let cases = fixtures::load("compile.json");
    assert_eq!(cases.len(), EXPECTED_CASES, "compile.json changed size");

    let mut failures = Vec::new();
    for case in &cases {
        let name = case["name"].as_str().expect("name");
        let body = case["body"].as_str().expect("body");
        let columns = case["columns"].as_u64().expect("columns") as u16;
        let codepage = fixtures::codepage(case["codepage"].as_str().expect("codepage"));
        let expect = &case["expect"];

        // The generator compiled against the bundled logo and an empty synced set.
        let device = fixtures::device("kitchen", columns, codepage);
        let resolver = images::for_device(&device, &SyncedImages::default());
        let outcome = compile(body, &device, &resolver);

        match (expect.get("error"), outcome) {
            (Some(error), Err(actual)) => {
                let code = error["code"].as_str().expect("code");
                let message = error["message"].as_str().expect("message");
                if actual.code != code || actual.message != message {
                    failures.push(format!(
                        "{name}: expected {code} \"{message}\", got {} \"{}\"",
                        actual.code, actual.message
                    ));
                }
            }
            (Some(error), Ok(_)) => failures.push(format!(
                "{name}: expected {} and it compiled",
                error["code"]
            )),
            (None, Err(actual)) => failures.push(format!(
                "{name}: expected to compile, refused with {} \"{}\"",
                actual.code, actual.message
            )),
            (None, Ok(job)) => {
                let hex = expect["hex"].as_str().expect("hex");
                let lines = expect["lines"].as_u64().expect("lines");
                if let Some(diff) = fixtures::difference(&fixtures::hex_decode(hex), &job.payload) {
                    failures.push(format!("{name}: {diff}"));
                }
                if u64::from(job.lines) != lines {
                    failures.push(format!("{name}: expected {lines} lines, got {}", job.lines));
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "{} of {} compile cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}
