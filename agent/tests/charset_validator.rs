use fenpos_agent::encoding::validator::validate;
use fenpos_agent::enums::{Align, Codepage, UnsupportedPolicy};
use fenpos_agent::markup::model::{Directive, Fill, Line, Span, SpanStyle};

/// One plain span, standing in for what the parser produces for text with no tags.
fn span(text: &str, column: usize) -> Span {
    Span {
        text: text.to_string(),
        style: SpanStyle::PLAIN,
        source_column: column,
    }
}

fn line(spans: Vec<Span>, fills: Vec<Fill>) -> Line {
    Line {
        align: Align::Left,
        wrap: None,
        spans,
        fills,
        directives: Vec::new(),
    }
}

fn text_line(text: &str) -> Line {
    line(vec![span(text, 1)], Vec::new())
}

fn fill(after_spans: usize, character: &str, column: usize) -> Fill {
    Fill::new(after_spans, character.to_string(), SpanStyle::PLAIN, column).unwrap()
}

#[test]
fn accepts_text_fully_representable_in_the_codepage() {
    let out = validate(
        text_line("Hyvaa paivaa"),
        Codepage::Cp437,
        UnsupportedPolicy::Reject,
    )
    .unwrap();
    assert_eq!("Hyvaa paivaa", out.plain_text());
}

#[test]
fn accepts_nordic_vowels_on_cp437() {
    let out = validate(
        text_line("Hyvää päivää"),
        Codepage::Cp437,
        UnsupportedPolicy::Reject,
    )
    .unwrap();
    assert_eq!("Hyvää päivää", out.plain_text());
}

#[test]
fn rejects_euro_sign_on_cp437() {
    let err = validate(text_line("€10"), Codepage::Cp437, UnsupportedPolicy::Reject).unwrap_err();
    assert_eq!("€", err.character());
    assert_eq!(1, err.column());
    assert_eq!(Codepage::Cp437, err.codepage());
    assert_eq!(
        "Character '€' at column 1 is not available in codepage CP437",
        err.to_string()
    );
}

#[test]
fn accepts_euro_sign_on_cp858() {
    let out = validate(text_line("€10"), Codepage::Cp858, UnsupportedPolicy::Reject).unwrap();
    assert_eq!("€10", out.plain_text());
}

#[test]
fn reports_astral_character_as_one_whole_character() {
    let err = validate(
        text_line("Hello 😎"),
        Codepage::Cp858,
        UnsupportedPolicy::Reject,
    )
    .unwrap_err();
    assert_eq!("😎", err.character());
    assert_eq!(2, err.character().encode_utf16().count());
    assert_eq!(7, err.column());
}

#[test]
fn reports_column_relative_to_the_original_element_including_markup() {
    // "<bold>ab</bold>€": the euro starts after 15 source characters.
    let l = line(
        vec![
            Span {
                text: "ab".into(),
                style: SpanStyle::PLAIN.with_bold(true),
                source_column: 7,
            },
            span("€", 16),
        ],
        Vec::new(),
    );
    let err = validate(l, Codepage::Cp437, UnsupportedPolicy::Reject).unwrap_err();
    assert_eq!(16, err.column());
}

#[test]
fn replace_policy_substitutes_question_mark() {
    let out = validate(
        text_line("€10"),
        Codepage::Cp437,
        UnsupportedPolicy::Replace,
    )
    .unwrap();
    assert_eq!("?10", out.plain_text());
}

#[test]
fn replace_policy_substitutes_one_question_mark_per_astral_character() {
    let out = validate(
        text_line("a😎b"),
        Codepage::Cp437,
        UnsupportedPolicy::Replace,
    )
    .unwrap();
    assert_eq!("a?b", out.plain_text());
}

#[test]
fn strip_policy_removes_the_character() {
    let out = validate(text_line("€10"), Codepage::Cp437, UnsupportedPolicy::Strip).unwrap();
    assert_eq!("10", out.plain_text());
}

#[test]
fn strip_policy_drops_a_span_that_becomes_empty() {
    let l = line(
        vec![
            Span {
                text: "€".into(),
                style: SpanStyle::PLAIN.with_bold(true),
                source_column: 7,
            },
            span("ok", 14),
        ],
        Vec::new(),
    );
    let out = validate(l, Codepage::Cp437, UnsupportedPolicy::Strip).unwrap();
    assert_eq!(1, out.spans.len());
    assert_eq!("ok", out.plain_text());
}

#[test]
fn preserves_styling_and_directives() {
    let mut l = line(
        vec![Span {
            text: "ok".into(),
            style: SpanStyle::PLAIN.with_bold(true),
            source_column: 7,
        }],
        Vec::new(),
    );
    l.directives.push(Directive::feed(2).unwrap());
    let out = validate(l, Codepage::Cp858, UnsupportedPolicy::Reject).unwrap();
    assert!(out.spans[0].style.bold());
    assert_eq!(1, out.directives.len());
}

#[test]
fn rejects_a_fill_character_the_codepage_cannot_represent() {
    // "a<fill char=€>b"
    let l = line(vec![span("a", 1), span("b", 15)], vec![fill(1, "€", 2)]);
    assert!(validate(l, Codepage::Cp437, UnsupportedPolicy::Reject).is_err());
}

#[test]
fn reports_the_fills_own_column_when_it_rejects_one() {
    let l = line(vec![span("a", 1), span("b", 15)], vec![fill(1, "€", 2)]);
    let err = validate(l, Codepage::Cp437, UnsupportedPolicy::Reject).unwrap_err();
    assert_eq!(2, err.column());
}

#[test]
fn leaves_a_printable_fill_character_alone() {
    let l = line(vec![span("a", 1), span("b", 15)], vec![fill(1, ".", 2)]);
    let out = validate(l, Codepage::Cp437, UnsupportedPolicy::Reject).unwrap();
    assert_eq!(".", out.fills[0].character());
}

#[test]
fn leaves_a_fills_index_alone_when_nothing_is_dropped() {
    let l = line(vec![span("a", 1), span("b", 8)], vec![fill(1, "-", 2)]);
    let out = validate(l, Codepage::Cp437, UnsupportedPolicy::Strip).unwrap();
    assert_eq!(1, out.fills[0].after_spans());
}

#[test]
fn substitutes_a_fill_character_under_the_replace_policy() {
    let l = line(vec![span("a", 1), span("b", 15)], vec![fill(1, "€", 2)]);
    let out = validate(l, Codepage::Cp437, UnsupportedPolicy::Replace).unwrap();
    assert_eq!("?", out.fills[0].character());
}

#[test]
fn drops_a_fill_whose_character_the_strip_policy_removes() {
    let l = line(vec![span("a", 1), span("b", 15)], vec![fill(1, "€", 2)]);
    let out = validate(l, Codepage::Cp437, UnsupportedPolicy::Strip).unwrap();
    assert!(out.fills.is_empty());
}

#[test]
fn moves_a_fill_past_a_span_the_strip_policy_removed() {
    // "š<fill>b": U+0161 is absent from CP437.
    let l = line(vec![span("š", 1), span("b", 8)], vec![fill(1, "-", 2)]);
    let out = validate(l, Codepage::Cp437, UnsupportedPolicy::Strip).unwrap();
    assert_eq!(1, out.spans.len());
    assert_eq!("b", out.spans[0].text);
    assert_eq!(0, out.fills[0].after_spans());
}

#[test]
fn moves_a_trailing_fill_past_a_dropped_span() {
    let l = line(vec![span("š", 1)], vec![fill(1, "-", 2)]);
    let out = validate(l, Codepage::Cp437, UnsupportedPolicy::Strip).unwrap();
    assert!(out.spans.is_empty());
    assert_eq!(0, out.fills[0].after_spans());
}

#[test]
fn moves_a_trailing_fill_past_a_partially_stripped_span() {
    let l = line(vec![span("aš", 1)], vec![fill(1, "-", 3)]);
    let out = validate(l, Codepage::Cp437, UnsupportedPolicy::Strip).unwrap();
    assert_eq!(1, out.spans.len());
    assert_eq!("a", out.spans[0].text);
    assert_eq!(1, out.fills[0].after_spans());
}

#[test]
fn keeps_the_surviving_fill_when_the_strip_policy_drops_its_neighbour() {
    // "a<fill char=€>b<fill char=.>c"
    let l = line(
        vec![span("a", 1), span("b", 15), span("c", 29)],
        vec![fill(1, "€", 2), fill(2, ".", 16)],
    );
    let out = validate(l, Codepage::Cp437, UnsupportedPolicy::Strip).unwrap();
    let texts: Vec<&str> = out.spans.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(vec!["a", "b", "c"], texts);
    assert_eq!(1, out.fills.len());
    assert_eq!(".", out.fills[0].character());
    assert_eq!(2, out.fills[0].after_spans());
}
