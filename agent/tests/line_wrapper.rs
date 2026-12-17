use fenpos_agent::enums::Align;
use fenpos_agent::markup::images::NoImages;
use fenpos_agent::markup::model::Line;
use fenpos_agent::markup::parser::parse;
use fenpos_agent::markup::wrap::wrap;

fn p(source: &str) -> Line {
    parse(source, &NoImages).unwrap_or_else(|e| panic!("{source:?} refused: {e:?}"))
}

fn wrapped(markup: &str, columns: u16) -> Vec<Line> {
    wrap(p(markup), columns)
}

fn plain_texts(lines: &[Line]) -> Vec<String> {
    lines.iter().map(Line::plain_text).collect()
}

#[test]
fn leaves_a_line_that_fits_untouched() {
    let lines = wrapped("Kahvi 2.50", 32);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].plain_text(), "Kahvi 2.50");
}

#[test]
fn breaks_at_the_space_before_exceeding_the_width() {
    assert_eq!(plain_texts(&wrapped("aaa bbb ccc", 7)), ["aaa bbb", "ccc"]);
}

#[test]
fn drops_the_space_at_the_break_point() {
    assert_eq!(plain_texts(&wrapped("aaaa bbbb", 4)), ["aaaa", "bbbb"]);
}

#[test]
fn hard_breaks_a_word_longer_than_the_width() {
    assert_eq!(
        plain_texts(&wrapped("aaaaaaaaaa", 4)),
        ["aaaa", "aaaa", "aa"]
    );
}

#[test]
fn drops_leading_whitespace_on_a_continuation() {
    assert_eq!(plain_texts(&wrapped("aaaa      bbbb", 4)), ["aaaa", "bbbb"]);
}

#[test]
fn double_width_text_wraps_at_half_the_columns() {
    assert_eq!(
        plain_texts(&wrapped("<size width=2 height=2>HELLO WORLD</size>", 20)),
        ["HELLO", "WORLD"]
    );
}

#[test]
fn single_width_text_of_the_same_length_does_not_wrap_at_that_width() {
    assert_eq!(plain_texts(&wrapped("HELLO WORLD", 20)), ["HELLO WORLD"]);
}

#[test]
fn preserves_style_across_a_break() {
    let lines = wrapped("<bold>aaaa bbbb</bold>", 4);
    assert_eq!(lines.len(), 2);
    assert!(lines[0].spans[0].style.bold());
    assert!(lines[1].spans[0].style.bold());
}

#[test]
fn keeps_a_style_boundary_that_falls_inside_a_fragment() {
    let lines = wrapped("<bold>ab</bold>cd ef", 4);
    assert_eq!(plain_texts(&lines), ["abcd", "ef"]);
    assert_eq!(lines[0].spans.len(), 2);
    assert!(lines[0].spans[0].style.bold());
    assert!(!lines[0].spans[1].style.bold());
}

#[test]
fn merges_neighbouring_text_of_equal_style_into_one_span() {
    let lines = wrapped("a&lt;b", 32);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].spans.len(), 1, "equal styles should collapse");
    assert_eq!(lines[0].plain_text(), "a<b");
}

#[test]
fn every_fragment_inherits_the_line_alignment() {
    let lines = wrapped("<align to=center>aaaa bbbb</align>", 4);
    assert_eq!(lines.len(), 2);
    for line in &lines {
        assert_eq!(line.align, Align::Center);
    }
}

#[test]
fn directives_attach_to_the_last_fragment_only() {
    let lines = wrapped("aaaa bbbb<feed lines=2>", 4);
    assert_eq!(lines.len(), 2);
    assert!(lines[0].directives.is_empty());
    assert_eq!(lines[1].directives.len(), 1);
}

#[test]
fn passes_through_a_directive_only_line() {
    let source = p("<cut>");
    let lines = wrap(source.clone(), 32);
    assert_eq!(lines, [source]);
}

#[test]
fn passes_through_an_empty_line() {
    let source = p("");
    let lines = wrap(source.clone(), 32);
    assert_eq!(lines, [source]);
}

#[test]
fn emits_a_character_that_is_wider_than_the_whole_line() {
    assert_eq!(
        plain_texts(&wrapped("<size width=8 height=8>ab</size>", 4)),
        ["a", "b"]
    );
}

#[test]
fn collapses_a_line_of_only_spaces_to_nothing() {
    let lines = wrapped("     ", 4);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].plain_text(), "");
}

#[test]
fn splits_an_astral_character_where_the_unit_walk_does_and_does_not_panic() {
    // The walk is over UTF-16 units, so at three columns the pair is cut between its halves.
    // Each half becomes U+FFFD when its row's text is rebuilt.
    let lines = wrapped("ab\u{1F600}cd", 3);
    assert_eq!(plain_texts(&lines), ["ab\u{FFFD}", "\u{FFFD}cd"]);
}

#[test]
fn keeps_an_astral_character_whole_when_it_fits_the_row() {
    let lines = wrapped("ab\u{1F600}cd", 4);
    assert_eq!(plain_texts(&lines), ["ab\u{1F600}", "cd"]);
}
