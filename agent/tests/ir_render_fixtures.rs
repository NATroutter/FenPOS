//! Byte parity with the Java IR renderer for every `job.dispatch` case in `ir_render.json`.
//!
//! Each case names a device, the rasters a `config.sync` left behind and the frame as the server
//! would send it. The frame goes through the codec and the renderer, and the payload and printed
//! line count must match exactly, or the refusal must carry the same message.

mod support;

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use fenpos_agent::device::registry::DeviceRegistry;
use fenpos_agent::link::frames::{AssetRaster, ServerFrame};
use fenpos_agent::link::{codec, ir};
use serde_json::Value;
use support::fixtures;

const EXPECTED_CASES: usize = 104;

fn registry_with(assets: &[Value]) -> DeviceRegistry {
    let rasters = assets
        .iter()
        .map(|asset| AssetRaster {
            name: asset["name"].as_str().expect("asset name").to_string(),
            width_dots: asset["widthDots"].as_u64().expect("widthDots") as u32,
            height_dots: asset["heightDots"].as_u64().expect("heightDots") as u32,
            data: Arc::from(
                STANDARD
                    .decode(asset["data"].as_str().expect("asset data"))
                    .expect("asset base64"),
            ),
        })
        .collect();
    let registry = DeviceRegistry::new();
    registry.apply_rasters(rasters);
    registry
}

/// Renders one case and describes how it departed from the fixture, or `None` when it matched.
fn check(case: &Value) -> Option<String> {
    let device = fixtures::device(
        "kitchen",
        case["device"]["columns"].as_u64().expect("columns") as u16,
        fixtures::codepage(case["device"]["codepage"].as_str().expect("codepage")),
    );
    let registry = registry_with(case["assets"].as_array().expect("assets"));

    let job = match codec::read(case["frame"].as_str().expect("frame")) {
        Ok(ServerFrame::JobDispatch(job)) => job,
        Ok(other) => return Some(format!("the codec read a {} frame", other.type_name())),
        Err(error) => return Some(format!("the codec refused the frame: {error}")),
    };

    let expect = &case["expect"];
    match (
        ir::render(&job, &device, &registry),
        expect["error"].as_str(),
    ) {
        (Ok(rendered), None) => {
            let hex = fixtures::hex_decode(expect["hex"].as_str().expect("hex"));
            if let Some(diff) = fixtures::difference(&hex, &rendered.payload) {
                return Some(diff);
            }
            let lines = expect["lines"].as_u64().expect("lines");
            (u64::from(rendered.lines) != lines)
                .then(|| format!("counted {} lines, expected {lines}", rendered.lines))
        }
        (Ok(rendered), Some(message)) => Some(format!(
            "rendered {} bytes, expected the refusal \"{message}\"",
            rendered.bytes()
        )),
        (Err(error), None) => Some(format!("refused with \"{error}\"")),
        (Err(error), Some(message)) => (error.message() != message)
            .then(|| format!("refused with \"{error}\", expected \"{message}\"")),
    }
}

#[test]
fn renders_every_dispatched_job_as_the_java_agent_did() {
    let cases = fixtures::load("ir_render.json");
    assert_eq!(cases.len(), EXPECTED_CASES, "ir_render.json changed size");

    let failures: Vec<String> = cases
        .iter()
        .filter_map(|case| {
            let name = case["name"].as_str().expect("name");
            check(case).map(|failure| format!("{name}: {failure}"))
        })
        .collect();

    assert!(
        failures.is_empty(),
        "{} of {} ir_render cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

#[test]
fn the_corpus_covers_refusals_as_well_as_payloads() {
    let cases = fixtures::load("ir_render.json");
    let refusals = cases
        .iter()
        .filter(|case| case["expect"]["error"].is_string())
        .count();

    assert_eq!(refusals, 10);
}
