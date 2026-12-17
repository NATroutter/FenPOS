mod support;

use std::collections::HashSet;

use fenpos_agent::markup::images::NoImages;
use fenpos_agent::markup::parser::parse_document;
use fenpos_agent::markup::tag::Tag;
use serde_json::Value;

/// The count the panel's own parity test pins, so a case deleted from the shared file is noticed
/// on both sides.
const EXPECTED_CASES: usize = 112;

#[derive(Debug, PartialEq, Eq)]
struct Refusal {
    code: String,
    line: u64,
    column: u64,
    detail: Option<String>,
    message: String,
}

struct ParityCase {
    name: String,
    markup: String,
    expected: Option<Refusal>,
}

fn refusal(value: &Value) -> Option<Refusal> {
    if value.is_null() {
        return None;
    }
    Some(Refusal {
        code: value["code"].as_str().expect("code").to_string(),
        line: value["line"].as_u64().expect("line"),
        column: value["column"].as_u64().expect("column"),
        detail: value["detail"].as_str().map(str::to_string),
        message: value["message"].as_str().expect("message").to_string(),
    })
}

fn cases() -> Vec<ParityCase> {
    let path = support::parity::parity_cases_path();
    let text = std::fs::read_to_string(&path).expect("read parity-cases.json");
    let parsed: Value = serde_json::from_str(&text).expect("parity-cases.json is JSON");
    parsed
        .as_array()
        .expect("parity-cases.json is an array")
        .iter()
        .map(|entry| {
            // The agent's own expectation wins where this side deliberately differs.
            let expected = match entry.get("agent") {
                Some(agent) if !agent.is_null() => refusal(agent),
                _ => refusal(&entry["refusal"]),
            };
            ParityCase {
                name: entry["name"].as_str().expect("name").to_string(),
                markup: entry["markup"].as_str().expect("markup").to_string(),
                expected,
            }
        })
        .collect()
}

#[test]
fn refuses_or_accepts_as_the_server_does() {
    let cases = cases();
    assert_eq!(
        cases.len(),
        EXPECTED_CASES,
        "the shared parity file changed size"
    );

    let mut failures = Vec::new();
    for case in &cases {
        let outcome = parse_document(&case.markup, &NoImages);
        match (&case.expected, outcome) {
            (None, Ok(_)) => {}
            (None, Err(error)) => failures.push(format!(
                "{}: expected to parse, refused with {} at {}:{} ({})",
                case.name, error.code, error.line, error.column, error.message
            )),
            (Some(expected), Ok(_)) => failures.push(format!(
                "{}: expected {} at {}:{}, but it parsed",
                case.name, expected.code, expected.line, expected.column
            )),
            (Some(expected), Err(error)) => {
                let actual = Refusal {
                    code: error.code.to_string(),
                    line: error.line as u64,
                    column: error.column as u64,
                    detail: error.detail.clone(),
                    message: error.message.clone(),
                };
                if &actual != expected {
                    failures.push(format!(
                        "{}:\n    expected {:?}\n    actual   {:?}",
                        case.name, expected, actual
                    ));
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "{} of {} parity cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

#[test]
fn every_tag_and_attribute_is_written_in_a_case() {
    let markups: Vec<String> = cases().into_iter().map(|case| case.markup).collect();
    let written = markups.join("\n").to_ascii_lowercase();

    let mut missing = Vec::new();
    for tag in Tag::ALL {
        let name = tag.tag_name();
        if !written.contains(&format!("<{name}")) {
            missing.push(format!("<{name}>"));
        }
        for (attribute, _) in tag.attributes() {
            if !writes_attribute_on_its_own_tag(&markups, name, attribute) {
                missing.push(format!("<{name}> {attribute}"));
            }
        }
    }

    assert!(
        missing.is_empty(),
        "tags and attributes no parity case writes: {missing:?}"
    );
}

#[test]
fn the_coverage_scan_reads_names_not_the_text_inside_values() {
    let expected =
        |names: &[&str]| -> HashSet<String> { names.iter().map(|name| name.to_string()).collect() };
    assert_eq!(
        attribute_names(" title=\"width=5\" type=bar"),
        expected(&["title", "type"])
    );
    assert_eq!(
        attribute_names(" data=a=b type=code128"),
        expected(&["data", "type"])
    );
}

/// Whether some case writes `attribute=` inside an opening `<tag ...>`, rather than merely
/// somewhere in the fixture under the same name.
fn writes_attribute_on_its_own_tag(markups: &[String], tag: &str, attribute: &str) -> bool {
    let opener = format!("<{tag}");
    for markup in markups {
        let lowered = markup.to_ascii_lowercase();
        let bytes = lowered.as_bytes();
        let mut from = 0;
        while let Some(found) = lowered[from..].find(&opener) {
            let start = from + found + opener.len();
            from = start;
            // The tag name must end here, so `<size` is not read as `<sizeable`.
            let ends = matches!(bytes.get(start), Some(b) if b.is_ascii_whitespace() || *b == b'>');
            if !ends {
                continue;
            }
            let mut end = start;
            let mut in_quotes = false;
            while end < bytes.len() {
                match bytes[end] {
                    b'"' => in_quotes = !in_quotes,
                    b'>' if !in_quotes => break,
                    _ => {}
                }
                end += 1;
            }
            if attribute_names(&lowered[start..end]).contains(attribute) {
                return true;
            }
        }
    }
    false
}

/// The attribute names one opening header writes, with each value skipped whole: quoted to its
/// closing quote, bare to the next space.
fn attribute_names(header: &str) -> HashSet<String> {
    let bytes = header.as_bytes();
    let is_name = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    let mut names = HashSet::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && !is_name(bytes[i]) {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && is_name(bytes[i]) {
            i += 1;
        }
        if start == i {
            break;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        names.insert(header[start..i].to_ascii_lowercase());
        i += 1;
        if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            i += 1;
        } else {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        }
    }
    names
}
