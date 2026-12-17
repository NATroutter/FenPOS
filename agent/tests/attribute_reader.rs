use std::collections::HashMap;

use fenpos_agent::markup::attributes::{
    AttributeSpec, AttributeTable, AttributeValue, RawAttribute, read,
};
use fenpos_agent::markup::error::{self, MarkupError};

fn table() -> AttributeTable {
    vec![
        ("width", AttributeSpec::integer(1, 100)),
        (
            "border",
            AttributeSpec::one_of(&["single", "double", "thick", "none"]),
        ),
        ("title", AttributeSpec::text(64)),
        ("lines", AttributeSpec::integer(1, 255).mark_required()),
        ("char", AttributeSpec::character()),
    ]
}

fn attribute(name: &str, value: &str, column: usize) -> RawAttribute {
    RawAttribute::new(name, value, column)
}

fn refusal(raw: &[RawAttribute]) -> MarkupError {
    read("box", raw, &table(), 3, 5).expect_err("the attributes must be refused")
}

fn int(value: i32) -> AttributeValue {
    AttributeValue::Integer(value)
}

fn txt(value: &str) -> AttributeValue {
    AttributeValue::Text(value.to_string())
}

#[test]
fn coerces_integers_and_returns_enums_in_the_tables_spelling() {
    let read = read(
        "box",
        &[
            attribute("width", "60", 6),
            attribute("border", "Double", 15),
            attribute("title", "Sales by hour", 29),
            attribute("lines", "3", 40),
        ],
        &table(),
        1,
        1,
    )
    .unwrap();

    let expected: HashMap<String, AttributeValue> = [
        ("width", int(60)),
        ("border", txt("double")),
        ("title", txt("Sales by hour")),
        ("lines", int(3)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    assert_eq!(read.values, expected);
    assert_eq!(read.column("border"), 15);
    assert_eq!(read.integer("width", 1), 60);
    assert_eq!(read.integer("missing", 7), 7);
}

#[test]
fn refuses_an_attribute_the_table_does_not_declare() {
    let e = refusal(&[attribute("colour", "red", 6)]);

    assert_eq!(e.code, error::UNKNOWN_ATTRIBUTE);
    assert_eq!(e.line, 3);
    assert_eq!(e.column, 6);
    assert_eq!(e.detail.as_deref(), Some("colour"));
    assert_eq!(e.message, "<box> has no attribute 'colour'");
}

#[test]
fn refuses_an_attribute_set_twice_even_when_the_first_was_empty() {
    let e = refusal(&[attribute("title", "", 6), attribute("title", "A", 15)]);

    assert_eq!(e.code, error::INVALID_ATTRIBUTE);
    assert_eq!(e.column, 15);
    assert_eq!(e.message, "<box> sets 'title' twice");
}

#[test]
fn refuses_a_missing_required_attribute_at_the_tags_column() {
    let e = refusal(&[]);

    assert_eq!(e.code, error::INVALID_ATTRIBUTE);
    assert_eq!(e.column, 5);
    assert_eq!(e.detail.as_deref(), Some("lines"));
    assert_eq!(e.message, "<box> requires lines");
}

#[test]
fn treats_an_empty_text_value_as_left_off() {
    let read = read(
        "box",
        &[attribute("title", "", 6), attribute("lines", "1", 15)],
        &table(),
        1,
        1,
    )
    .unwrap();

    let expected: HashMap<String, AttributeValue> =
        [("lines".to_string(), int(1))].into_iter().collect();
    assert_eq!(read.values, expected);
}

#[test]
fn refuses_a_required_text_attribute_written_empty_as_missing() {
    let table = vec![("font", AttributeSpec::text(64).mark_required())];
    let e = read("text", &[attribute("font", "", 7)], &table, 1, 1).unwrap_err();

    assert_eq!(e.code, error::INVALID_ATTRIBUTE);
    assert_eq!(e.column, 1);
    assert_eq!(e.message, "<text> requires font");
}

#[test]
fn accepts_only_ascii_whole_numbers() {
    for value in ["+3", " 3", "٣", "3.0", "", "99999999999"] {
        let e = refusal(&[attribute("width", value, 6)]);

        assert_eq!(e.code, error::INVALID_ATTRIBUTE, "{value}");
        assert_eq!(e.column, 6, "{value}");
        assert_eq!(
            e.message,
            format!("<box> width={value} is not accepted; expected a whole number from 1 to 100"),
            "{value}"
        );
    }
}

#[test]
fn refuses_a_whole_number_outside_its_range() {
    assert_eq!(
        refusal(&[attribute("width", "0", 6)]).message,
        "<box> width=0 is not accepted; expected a whole number from 1 to 100"
    );
    assert_eq!(
        refusal(&[attribute("width", "101", 6)]).message,
        "<box> width=101 is not accepted; expected a whole number from 1 to 100"
    );
}

#[test]
fn lists_an_enums_values_in_the_tables_spelling() {
    assert_eq!(
        refusal(&[attribute("border", "wavy", 6)]).message,
        "<box> border=wavy is not accepted; expected single, double, thick or none"
    );
}

#[test]
fn refuses_text_longer_than_its_limit() {
    let title = "x".repeat(65);

    assert_eq!(
        refusal(&[attribute("title", &title, 6)]).message,
        format!("<box> title={title} is not accepted; expected at most 64 characters")
    );
}

#[test]
fn counts_a_text_limit_in_utf16_units() {
    let title = "😀".repeat(33);

    assert_eq!(
        refusal(&[attribute("title", &title, 6)]).message,
        format!("<box> title={title} is not accepted; expected at most 64 characters")
    );
}

#[test]
fn takes_exactly_one_character_counted_in_code_points() {
    let read = read(
        "box",
        &[attribute("char", "😀", 6), attribute("lines", "1", 15)],
        &table(),
        1,
        1,
    )
    .unwrap();

    assert_eq!(read.string("char"), Some("😀"));
    assert_eq!(
        refusal(&[attribute("char", "ab", 6)]).message,
        "<box> char=ab is not accepted; expected a single character"
    );
    assert_eq!(
        refusal(&[attribute("char", "", 6)]).message,
        "<box> char= is not accepted; expected a single character"
    );
}
