use fenpos_agent::markup::fill::resolve;
use fenpos_agent::markup::images::NoImages;
use fenpos_agent::markup::model::Line;
use fenpos_agent::markup::parser::parse;

const COLUMNS: u16 = 42;

fn p(source: &str) -> Line {
    parse(source, &NoImages).unwrap_or_else(|e| panic!("{source:?} refused: {e:?}"))
}

fn filled_at(source: &str, columns: u16) -> String {
    resolve(p(source), columns).plain_text()
}

fn filled(source: &str) -> String {
    filled_at(source, COLUMNS)
}

#[test]
fn pads_a_two_column_row_to_the_papers_width() {
    assert_eq!(
        filled("Coffee<fill>2.50"),
        format!("Coffee{}2.50", " ".repeat(32))
    );
}

#[test]
fn lands_the_row_exactly_on_the_papers_edge() {
    assert_eq!(
        resolve(p("Coffee<fill>2.50"), COLUMNS).columns(),
        COLUMNS as usize
    );
}

#[test]
fn repeats_the_character_the_tag_named() {
    assert_eq!(
        filled("Coffee<fill char=.>2.50"),
        format!("Coffee{}2.50", ".".repeat(32))
    );
}

#[test]
fn splits_the_slack_evenly_between_several_fills() {
    assert_eq!(
        filled("Qty<fill>Item<fill>Price"),
        format!("Qty{}Item{}Price", " ".repeat(15), " ".repeat(15))
    );
}

#[test]
fn gives_an_uneven_remainder_to_the_earliest_gap() {
    assert_eq!(
        filled("Qty<fill>Items<fill>Price"),
        format!("Qty{}Items{}Price", " ".repeat(15), " ".repeat(14))
    );
}

#[test]
fn still_lands_on_the_edge_when_the_remainder_is_uneven() {
    assert_eq!(
        resolve(p("Qty<fill>Items<fill>Price"), COLUMNS).columns(),
        COLUMNS as usize
    );
}

#[test]
fn emits_nothing_when_the_text_already_fills_the_paper() {
    let text = "x".repeat(42);
    assert_eq!(filled(&format!("{text}<fill>")), text);
}

#[test]
fn emits_nothing_when_the_text_overruns_the_paper() {
    assert_eq!(
        filled("A very long product name that goes here<fill>12.50"),
        "A very long product name that goes here12.50"
    );
}

#[test]
fn pads_a_single_fill_given_only_a_few_columns_of_slack() {
    assert_eq!(filled_at("Coffee<fill>2.50", 12), "Coffee  2.50");
}

#[test]
fn emits_nothing_when_the_budget_is_smaller_than_one_fill_character() {
    let line = resolve(p("X<size width=2 height=2>A<fill>B</size>"), 6);
    assert_eq!(line.plain_text(), "XAB");
    assert_eq!(line.columns(), 5);
}

#[test]
fn spends_a_budget_in_whole_characters_under_a_width_multiplier() {
    let line = resolve(p("X<size width=2 height=2>A<fill>B</size>"), COLUMNS);
    assert_eq!(line.plain_text(), format!("XA{}B", " ".repeat(18)));
    assert_eq!(line.columns(), 41);
}

#[test]
fn returns_a_line_with_no_fills_untouched() {
    let line = p("Coffee 2.50");
    assert_eq!(resolve(line.clone(), COLUMNS), line);
}

#[test]
fn empties_the_fills_it_resolved() {
    assert!(resolve(p("a<fill>b"), COLUMNS).fills.is_empty());
}

#[test]
fn draws_a_rule_from_a_fill_that_is_alone_on_its_line() {
    assert_eq!(filled("<fill char=->"), "-".repeat(42));
}

#[test]
fn right_aligns_a_segment_when_the_fill_leads() {
    assert_eq!(filled("<fill>2.50"), format!("{}2.50", " ".repeat(38)));
}

#[test]
fn pads_to_the_edge_when_the_fill_trails() {
    assert_eq!(filled("Total<fill>"), format!("Total{}", " ".repeat(37)));
}

#[test]
fn gives_the_single_column_of_slack_to_the_first_fill() {
    assert_eq!(filled_at("ab<fill><fill><fill>", 3), "ab ");
}

#[test]
fn inserts_the_pad_as_a_span_of_its_own_between_the_two_it_separates() {
    let line = resolve(p("a<fill>b"), COLUMNS);
    let texts: Vec<&str> = line.spans.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, ["a", " ".repeat(40).as_str(), "b"]);
}
