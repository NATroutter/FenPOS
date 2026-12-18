use fenpos_agent::markup::attributes::RawAttribute;
use fenpos_agent::markup::error::{self, MarkupError};
use fenpos_agent::markup::tokenizer::{MarkupToken, decode_entities, tokenize};

fn text(text: &str, entity: bool, line: usize, column: usize) -> MarkupToken {
    MarkupToken::Text {
        text: text.to_string(),
        entity,
        line,
        column,
    }
}

fn open(name: &str, attributes: Vec<RawAttribute>, line: usize, column: usize) -> MarkupToken {
    MarkupToken::Open {
        name: name.to_string(),
        attributes,
        line,
        column,
    }
}

fn close(name: &str, line: usize, column: usize) -> MarkupToken {
    MarkupToken::Close {
        name: name.to_string(),
        line,
        column,
    }
}

fn refusal(source: &str) -> MarkupError {
    tokenize(source).expect_err("the source must be refused")
}

#[test]
fn emits_one_text_token_for_a_plain_line() {
    assert_eq!(
        tokenize("Coffee 2.50").unwrap(),
        vec![text("Coffee 2.50", false, 1, 1)]
    );
}

#[test]
fn splits_lines_on_newlines_and_restarts_the_column() {
    assert_eq!(
        tokenize("ab\ncd").unwrap(),
        vec![
            text("ab", false, 1, 1),
            MarkupToken::Break { line: 1, column: 3 },
            text("cd", false, 2, 1),
        ]
    );
}

#[test]
fn decodes_each_entity_into_a_token_of_its_own_at_its_column() {
    assert_eq!(
        tokenize("a&quot;&lbrace;&lt;&amp;").unwrap(),
        vec![
            text("a", false, 1, 1),
            text("\"", true, 1, 2),
            text("{", true, 1, 8),
            text("<", true, 1, 16),
            text("&", true, 1, 20),
        ]
    );
}

#[test]
fn keeps_an_ampersand_that_starts_no_entity() {
    assert_eq!(
        tokenize("Fish & Chips").unwrap(),
        vec![text("Fish & Chips", false, 1, 1)]
    );
}

#[test]
fn reads_bare_and_quoted_attributes_with_decoded_values_and_key_columns() {
    let tokens = tokenize("<x title=\"He said &quot;hi&quot;\" char=&amp; other=&lt;>").unwrap();
    assert_eq!(
        tokens[0],
        open(
            "x",
            vec![
                RawAttribute::new("title", "He said \"hi\"", 4),
                RawAttribute::new("char", "&", 35),
                RawAttribute::new("other", "<", 46),
            ],
            1,
            1
        )
    );
}

#[test]
fn keeps_the_tag_name_as_written_and_lower_cases_keys() {
    assert_eq!(
        tokenize("<SIZE WIDTH=2>").unwrap()[0],
        open("SIZE", vec![RawAttribute::new("width", "2", 7)], 1, 1)
    );
}

#[test]
fn reads_a_closing_tag() {
    assert_eq!(
        tokenize("a</bold>").unwrap(),
        vec![text("a", false, 1, 1), close("bold", 1, 2)]
    );
}

#[test]
fn reads_a_raw_quote_inside_a_bare_value_as_part_of_it() {
    match &tokenize("<fill char=a\">").unwrap()[0] {
        MarkupToken::Open { attributes, .. } => {
            assert_eq!(attributes, &vec![RawAttribute::new("char", "a\"", 7)]);
        }
        other => panic!("expected an opening tag, got {other:?}"),
    }
}

#[test]
fn refuses_a_value_written_against_the_tag_name() {
    let e = refusal("<align=center>");

    assert_eq!(e.code, error::UNKNOWN_ATTRIBUTE);
    assert_eq!(e.column, 7);
    assert_eq!(e.detail.as_deref(), Some("="));
    assert_eq!(e.message, "<align> attributes are written key=value");
    assert_eq!(e.to_string(), e.message);
}

#[test]
fn refuses_a_quoted_value_with_no_closing_quote_as_an_unterminated_tag() {
    let e = refusal("<fill char=\">");

    assert_eq!(e.code, error::UNKNOWN_TAG);
    assert_eq!(e.column, 1);
    assert_eq!(e.detail.as_deref(), Some("<fill char=\">"));
    assert_eq!(e.message, "Unterminated tag; write &lt; for a literal '<'");
}

#[test]
fn refuses_a_tag_whose_closing_bracket_is_on_a_later_line() {
    let e = refusal("<bold\n>");

    assert_eq!(e.code, error::UNKNOWN_TAG);
    assert_eq!(e.detail.as_deref(), Some("<bold"));
}

#[test]
fn refuses_a_control_character_in_text_at_its_column() {
    let e = refusal("a\u{1}");

    assert_eq!(e.code, error::CONTROL_CHARACTER);
    assert_eq!(e.column, 2);
    assert_eq!(e.detail.as_deref(), Some("U+0001"));
    assert_eq!(
        e.message,
        "Control characters cannot be printed; use markup tags for formatting"
    );
}

#[test]
fn refuses_a_control_character_in_a_value_at_its_key() {
    let e = refusal("<fill char=a\u{1}>");

    assert_eq!(e.code, error::CONTROL_CHARACTER);
    assert_eq!(e.column, 7);
    assert_eq!(e.detail.as_deref(), Some("char"));
}

#[test]
fn refuses_delete_and_c1_controls_at_their_column() {
    let delete = refusal("a\u{7f}b");

    assert_eq!(delete.code, error::CONTROL_CHARACTER);
    assert_eq!(delete.column, 2);
    assert_eq!(delete.detail.as_deref(), Some("U+007F"));

    let c1 = refusal("a\u{85}b");

    assert_eq!(c1.code, error::CONTROL_CHARACTER);
    assert_eq!(c1.column, 2);
    assert_eq!(c1.detail.as_deref(), Some("U+0085"));
}

#[test]
fn refuses_a_later_syntax_error_before_anything_is_parsed() {
    assert_eq!(refusal("<feed lines=0>\n<bold x\">").line, 2);
}

#[test]
fn skips_indentation_before_a_tag_and_keeps_its_column() {
    assert_eq!(
        tokenize("  <bold>").unwrap()[0],
        open("bold", Vec::new(), 1, 3)
    );
    assert_eq!(
        tokenize("\t<bold>").unwrap()[0],
        open("bold", Vec::new(), 1, 2)
    );
}

#[test]
fn skips_indentation_before_a_closing_tag_inside_a_multi_line_block() {
    assert_eq!(
        tokenize("<qr>abc\n  </qr>").unwrap(),
        vec![
            open("qr", Vec::new(), 1, 1),
            text("abc", false, 1, 5),
            MarkupToken::Break { line: 1, column: 8 },
            close("qr", 2, 3),
        ]
    );
}

#[test]
fn keeps_indentation_before_text() {
    assert_eq!(
        tokenize("  - no onion").unwrap(),
        vec![text("  - no onion", false, 1, 1)]
    );
}

#[test]
fn still_refuses_a_tab_before_text() {
    assert_eq!(refusal("\tx").code, error::CONTROL_CHARACTER);
}

#[test]
fn decodes_only_whole_entities_in_a_value() {
    assert_eq!(decode_entities("R&D &quot; &amp; &lt;"), "R&D \" & <");
    assert_eq!(decode_entities("&lt"), "&lt");
    assert_eq!(decode_entities("&amp;lt;"), "&lt;");
}

#[test]
fn counts_columns_in_utf16_units_after_an_astral_character() {
    assert_eq!(
        tokenize("😀<bold>").unwrap(),
        vec![text("😀", false, 1, 1), open("bold", Vec::new(), 1, 3)]
    );
}
