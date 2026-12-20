use fenpos_agent::enums::{Align, BarcodeSystem, CutMode, Font};
use fenpos_agent::markup::error::{self, MarkupError};
use fenpos_agent::markup::images::{ImageResolver, NoImages};
use fenpos_agent::markup::model::{Directive, Image, Line, Spacing};
use fenpos_agent::markup::parser::{parse, parse_document};

fn p(source: &str) -> Line {
    parse(source, &NoImages).unwrap_or_else(|e| panic!("{source:?} refused: {e:?}"))
}

fn refused(source: &str) -> MarkupError {
    match parse(source, &NoImages) {
        Ok(line) => panic!("{source:?} should be refused, parsed to {line:?}"),
        Err(e) => e,
    }
}

fn doc(source: &str) -> Vec<Line> {
    parse_document(source, &NoImages).unwrap_or_else(|e| panic!("{source:?} refused: {e:?}"))
}

fn doc_refused(source: &str) -> MarkupError {
    match parse_document(source, &NoImages) {
        Ok(lines) => panic!("{source:?} should be refused, parsed to {lines:?}"),
        Err(e) => e,
    }
}

fn texts(line: &Line) -> Vec<&str> {
    line.spans.iter().map(|s| s.text.as_str()).collect()
}

fn qr_content(line: &Line) -> &str {
    match &line.directives[0] {
        Directive::Qr { content, .. } => content,
        other => panic!("not a QR: {other:?}"),
    }
}

// Text and entities

#[test]
fn parses_plain_text_as_one_unstyled_span() {
    let line = p("Kahvi 2.50");

    assert_eq!(line.spans.len(), 1);
    assert_eq!(line.spans[0].text, "Kahvi 2.50");
    assert!(!line.spans[0].style.bold());
    assert_eq!(line.align, Align::Left);
}

#[test]
fn parses_empty_element_as_blank_line() {
    let line = p("");

    assert!(line.spans.is_empty());
    assert!(line.directives.is_empty());
    assert!(!line.is_directive_only());
}

#[test]
fn decodes_entities_into_literal_characters() {
    assert_eq!(p("a &lt; b &amp; c").plain_text(), "a < b & c");
}

#[test]
fn decodes_the_quote_and_brace_entities() {
    assert_eq!(p("&quot;&lbrace;").plain_text(), "\"{");
}

#[test]
fn treats_ampersand_that_starts_no_entity_as_literal() {
    assert_eq!(p("Fish & Chips 50% &x").plain_text(), "Fish & Chips 50% &x");
}

#[test]
fn spans_record_their_source_column() {
    let line = p("<bold>ab</bold>cd");

    assert_eq!(line.spans[0].source_column, 7);
    assert_eq!(line.spans[1].source_column, 16);
}

#[test]
fn entity_becomes_its_own_span_so_later_columns_stay_exact() {
    let line = p("a&lt;b");

    assert_eq!(line.spans.len(), 3);
    assert_eq!(line.spans[0].source_column, 1);
    assert_eq!(line.spans[1].source_column, 2);
    assert_eq!(line.spans[2].source_column, 6);
    assert_eq!(line.plain_text(), "a<b");
}

// Styling

#[test]
fn applies_bold_to_enclosed_text_only() {
    let line = p("<bold>Total:</bold> 12.30");

    assert_eq!(line.spans.len(), 2);
    assert_eq!(line.spans[0].text, "Total:");
    assert!(line.spans[0].style.bold());
    assert_eq!(line.spans[1].text, " 12.30");
    assert!(!line.spans[1].style.bold());
}

#[test]
fn applies_nested_tags_cumulatively() {
    let line = p("<bold><underline>x</underline></bold>");

    let style = line.spans[0].style;
    assert!(style.bold());
    assert_eq!(style.underline(), 1);
}

#[test]
fn parses_underline_thickness() {
    assert_eq!(
        p("<underline weight=2>x</underline>").spans[0]
            .style
            .underline(),
        2
    );
}

#[test]
fn parses_font_selection() {
    assert_eq!(p("<text font=b>x</text>").spans[0].style.font(), Font::B);
}

#[test]
fn tag_names_are_case_insensitive() {
    assert!(p("<BOLD>x</BOLD>").spans[0].style.bold());
}

// Alignment

#[test]
fn alignment_becomes_a_line_property_rather_than_a_span_style() {
    let line = p("<align to=center>RECEIPT</align>");

    assert_eq!(line.align, Align::Center);
    assert_eq!(line.plain_text(), "RECEIPT");
}

#[test]
fn rejects_alignment_that_does_not_enclose_the_whole_line() {
    let thrown = refused("<align to=center>x</align> trailing");

    assert_eq!(thrown.code, error::INVALID_ALIGN_SCOPE);
}

#[test]
fn rejects_a_second_alignment_tag() {
    let thrown = refused("<align to=left><align to=right>x</align></align>");

    assert_eq!(thrown.code, error::INVALID_ALIGN_SCOPE);
}

#[test]
fn rejects_align_reopened_after_the_first_closed_on_the_same_line() {
    let thrown = refused("<align to=center>a</align><align to=left>b</align>");

    assert_eq!(thrown.code, error::INVALID_ALIGN_SCOPE);
    assert_eq!(thrown.detail.as_deref(), Some("align"));
    assert_eq!(thrown.column, 27);
}

#[test]
fn rejects_alignment_opened_inside_a_styling_tag_same_as_wrap() {
    let thrown = refused("<bold><align to=right>x</align></bold>");

    assert_eq!(thrown.code, error::INVALID_ALIGN_SCOPE);
}

// Directives

#[test]
fn parses_cut_as_a_directive_only_line() {
    let line = p("<cut>");

    assert!(line.is_directive_only());
    assert_eq!(line.directives, vec![Directive::Cut(CutMode::Full)]);
}

#[test]
fn parses_partial_cut() {
    assert_eq!(
        p("<cut mode=partial>").directives,
        vec![Directive::Cut(CutMode::Partial)]
    );
}

#[test]
fn parses_feed_with_line_count() {
    assert_eq!(p("<feed lines=3>").directives, vec![Directive::Feed(3)]);
}

#[test]
fn parses_rule_alone_on_its_line() {
    assert_eq!(p("<hr>").directives, vec![Directive::Rule("-".to_string())]);
}

#[test]
fn rejects_rule_sharing_a_line_with_text() {
    assert_eq!(refused("Total <hr>").code, error::INVALID_RULE_SCOPE);
}

#[test]
fn void_tags_cannot_be_closed() {
    assert_eq!(refused("<cut></cut>").code, error::UNEXPECTED_CLOSE_TAG);
}

// Errors

#[test]
fn rejects_unknown_tag_at_its_own_column() {
    let thrown = refused("ab <blink>x</blink>");

    assert_eq!(thrown.code, error::UNKNOWN_TAG);
    assert_eq!(thrown.line, 1);
    assert_eq!(thrown.column, 4);
    assert_eq!(thrown.detail.as_deref(), Some("blink"));
}

#[test]
fn rejects_unclosed_tag_at_the_opening_column() {
    let thrown = refused("Total: <bold>12.30");

    assert_eq!(thrown.code, error::UNCLOSED_TAG);
    assert_eq!(thrown.line, 1);
    assert_eq!(thrown.column, 8);
    assert_eq!(thrown.detail.as_deref(), Some("bold"));
}

#[test]
fn rejects_closing_tag_with_no_matching_open() {
    let thrown = refused("x</bold>");

    assert_eq!(thrown.code, error::UNEXPECTED_CLOSE_TAG);
    assert_eq!(thrown.line, 1);
    assert_eq!(thrown.column, 2);
}

#[test]
fn rejects_overlapping_tags() {
    assert_eq!(
        refused("<bold><underline>x</bold></underline>").code,
        error::UNEXPECTED_CLOSE_TAG
    );
}

// Server-rendered refusals

#[test]
fn rejects_every_server_rendered_block_tag() {
    for name in [
        "box", "table", "row", "cell", "chart", "series", "labels", "bar",
    ] {
        let thrown = refused(&format!("<{name}>x</{name}>"));

        assert_eq!(thrown.code, error::SERVER_RENDERED, "{name}");
    }
}

#[test]
fn rejects_a_server_rendered_block_tag_at_its_column_naming_it() {
    let thrown = refused("ab <table>x</table>");

    assert_eq!(thrown.code, error::SERVER_RENDERED);
    assert_eq!(thrown.line, 1);
    assert_eq!(thrown.column, 4);
    assert_eq!(thrown.detail.as_deref(), Some("table"));
}

#[test]
fn rejects_a_server_rendered_block_tags_close_tag_with_no_open() {
    let thrown = refused("</table>");

    assert_eq!(thrown.code, error::SERVER_RENDERED);
    assert_eq!(thrown.detail.as_deref(), Some("table"));
}

#[test]
fn rejects_a_font_other_than_a_or_b() {
    let stored = refused("<text font=roboto>x</text>");

    assert_eq!(stored.code, error::SERVER_RENDERED);
    assert_eq!(stored.column, 7);
    assert_eq!(stored.detail.as_deref(), Some("text"));

    let neither = refused("<text font=Roboto>x</text>");

    assert_eq!(neither.code, error::INVALID_ATTRIBUTE);
    assert_eq!(neither.column, 7);
    assert_eq!(neither.detail.as_deref(), Some("font"));
}

#[test]
fn rejects_image_content_that_is_inline_data() {
    let thrown = refused("<image>data:image/png;base64,AAAA</image>");

    assert_eq!(thrown.code, error::SERVER_RENDERED);
    assert_eq!(thrown.column, 1);
    assert_eq!(thrown.detail.as_deref(), Some("image"));
}

#[test]
fn leaves_wrap_unset_when_no_tag_is_present() {
    assert_eq!(p("Yhteensa 14.80").wrap, None);
}

#[test]
fn reads_nowrap_as_a_refusal_to_wrap() {
    assert_eq!(p("<nowrap>Yhteensa</nowrap>").wrap, Some(false));
}

#[test]
fn reads_wrap_as_a_request_to_wrap() {
    assert_eq!(p("<wrap>Iso kahvi</wrap>").wrap, Some(true));
}

#[test]
fn nests_with_alignment_in_either_order() {
    let inner = p("<align to=right><nowrap>x</nowrap></align>");
    let outer = p("<nowrap><align to=right>x</align></nowrap>");

    assert_eq!(inner.align, Align::Right);
    assert_eq!(inner.wrap, Some(false));
    assert_eq!(outer.align, Align::Right);
    assert_eq!(outer.wrap, Some(false));
}

#[test]
fn refuses_text_around_a_wrap_tag() {
    assert_eq!(
        refused("Total: <nowrap>14.80</nowrap>").code,
        error::INVALID_WRAP_SCOPE
    );
    assert_eq!(
        refused("<nowrap>14.80</nowrap> paid").code,
        error::INVALID_WRAP_SCOPE
    );
}

#[test]
fn refuses_a_line_that_both_wraps_and_does_not() {
    assert_eq!(
        refused("<wrap><nowrap>x</nowrap></wrap>").code,
        error::INVALID_WRAP_SCOPE
    );
}

#[test]
fn rejects_nowrap_reopened_after_wrap_closed_on_the_same_line() {
    let thrown = refused("<wrap>a</wrap><nowrap>b</nowrap>");

    assert_eq!(thrown.code, error::INVALID_WRAP_SCOPE);
    assert_eq!(thrown.detail.as_deref(), Some("nowrap"));
    assert_eq!(thrown.column, 15);
}

#[test]
fn refuses_a_wrap_tag_inside_a_styling_tag() {
    assert_eq!(
        refused("<bold><nowrap>x</nowrap></bold>").code,
        error::INVALID_WRAP_SCOPE
    );
}

#[test]
fn encloses_styling_tags() {
    let line = p("<nowrap><bold>Yhteensa 14.80</bold></nowrap>");

    assert_eq!(line.wrap, Some(false));
    assert!(line.spans[0].style.bold());
}

#[test]
fn permits_a_rule_where_wrapping_is_a_no_op() {
    let line = p("<nowrap><hr></nowrap>");

    assert_eq!(line.wrap, Some(false));
    assert_eq!(line.directives, vec![Directive::Rule("-".to_string())]);
}

#[test]
fn refuses_nowrap_closing_an_open_wrap() {
    assert_eq!(
        refused("<wrap>x</nowrap>").code,
        error::UNEXPECTED_CLOSE_TAG
    );
}

#[test]
fn reports_the_column_of_the_offending_wrap_tag() {
    let thrown = refused("Total: <nowrap>14.80</nowrap>");

    assert_eq!(thrown.code, error::INVALID_WRAP_SCOPE);
    assert_eq!(thrown.column, 8);
}

// Blocks

#[test]
fn parses_qr_with_the_default_module_size() {
    let line = p("<qr>https://fenpos.test/x</qr>");

    assert!(line.is_directive_only());
    assert_eq!(
        line.directives,
        vec![Directive::qr("https://fenpos.test/x".to_string(), 6).unwrap()]
    );
}

#[test]
fn parses_qr_module_size() {
    assert_eq!(
        p("<qr size=12>x</qr>").directives,
        vec![Directive::qr("x".to_string(), 12).unwrap()]
    );
}

#[test]
fn parses_barcode_symbology() {
    assert_eq!(
        p("<barcode type=code39>FENPOS</barcode>").directives,
        vec![Directive::barcode(BarcodeSystem::Code39, "FENPOS".to_string()).unwrap()]
    );
}

#[test]
fn accepts_every_symbology_the_panel_offers() {
    for system in BarcodeSystem::ALL {
        let line = p(&format!(
            "<barcode type={}>12345670</barcode>",
            system.wire().to_lowercase()
        ));

        assert_eq!(
            line.directives,
            vec![Directive::barcode(*system, "12345670".to_string()).unwrap()],
            "symbology {system:?}"
        );
    }
}

fn pdf417(line: &Line) -> (&str, u8, u8) {
    match &line.directives[0] {
        Directive::Pdf417 {
            content,
            error_level,
            columns,
            ..
        } => (content, *error_level, *columns),
        other => panic!("not a PDF417: {other:?}"),
    }
}

#[test]
fn parses_pdf417_with_the_default_error_level() {
    let line = p("<pdf417>FENPOS</pdf417>");

    assert_eq!(line.directives.len(), 1);
    let (content, level, _) = pdf417(&line);
    assert_eq!(content, "FENPOS");
    assert_eq!(level, 1);
}

#[test]
fn parses_pdf417_error_level() {
    assert_eq!(pdf417(&p("<pdf417 level=5>x</pdf417>")).1, 5);
}

#[test]
fn pdf417_states_a_column_count_that_fits_the_narrowest_paper() {
    let columns = pdf417(&p("<pdf417>x</pdf417>")).2 as usize;

    let width_dots = (17 * (columns + 4) + 1) * 3;
    assert!(
        width_dots <= 384,
        "a PDF417 of {columns} columns is {width_dots} dots wide"
    );
}

#[test]
fn accepts_pdf417_error_level_zero() {
    assert_eq!(pdf417(&p("<pdf417 level=0>x</pdf417>")).1, 0);
}

#[test]
fn captures_block_content_as_data_rather_than_spans() {
    let line = p("<qr>a b c</qr>");

    assert!(line.spans.is_empty());
    assert_eq!(qr_content(&line), "a b c");
}

#[test]
fn decodes_entities_inside_a_block_into_its_payload() {
    assert_eq!(qr_content(&p("<qr>a&amp;b&lt;c</qr>")), "a&b<c");
}

#[test]
fn rejects_markup_inside_a_block() {
    let thrown = refused("<qr>a<bold>b</bold></qr>");

    assert_eq!(thrown.code, error::INVALID_BLOCK_SCOPE);
    assert_eq!(thrown.column, 6);
}

#[test]
fn rejects_an_empty_block() {
    let thrown = refused("<qr></qr>");

    assert_eq!(thrown.code, error::INVALID_TAG_ARGUMENT);
    assert_eq!(thrown.message, "QR code content must not be empty");
}

#[test]
fn rejects_non_ascii_symbol_content() {
    let thrown = refused("<qr>Kahvilä</qr>");

    assert_eq!(thrown.code, error::INVALID_TAG_ARGUMENT);
    assert!(
        thrown.message.starts_with("QR code content must be ASCII;"),
        "{}",
        thrown.message
    );
}

#[test]
fn rejects_block_sharing_its_element_with_text() {
    let thrown = refused("Scan: <qr>x</qr>");

    assert_eq!(thrown.code, error::INVALID_BLOCK_SCOPE);
    assert_eq!(thrown.column, 7);
}

#[test]
fn rejects_two_blocks_in_one_element() {
    let thrown = refused("<qr>x</qr><qr>y</qr>");

    assert_eq!(thrown.code, error::INVALID_BLOCK_SCOPE);
    assert_eq!(thrown.column, 1);
}

#[test]
fn rejects_a_block_sharing_its_element_with_a_rule() {
    assert_eq!(refused("<hr><qr>x</qr>").code, error::INVALID_RULE_SCOPE);
}

#[test]
fn permits_alignment_around_a_block() {
    let line = p("<align to=center><qr>x</qr></align>");

    assert_eq!(line.align, Align::Center);
    assert_eq!(
        line.directives,
        vec![Directive::qr("x".to_string(), 6).unwrap()]
    );
}

#[test]
fn rejects_an_unclosed_block() {
    let thrown = refused("<qr>x");

    assert_eq!(thrown.code, error::UNCLOSED_TAG);
    assert_eq!(thrown.column, 1);
}

// Images

fn one_dot() -> Image {
    Image::new(1, 1, vec![0x80u8]).unwrap()
}

/// A resolver holding exactly one image at exactly one printed width.
fn holding(name: &'static str, width_percent: u8) -> impl ImageResolver {
    move |requested: &str, requested_percent: u8| {
        (requested == name && requested_percent == width_percent).then(one_dot)
    }
}

fn logo_at_any_width() -> impl ImageResolver {
    |name: &str, _width: u8| (name == "logo").then(one_dot)
}

fn with(images: &dyn ImageResolver, source: &str) -> Result<Line, MarkupError> {
    parse(source, images)
}

#[test]
fn resolves_an_image_against_what_the_agent_holds() {
    let line = with(&holding("logo", 100), "<image>logo</image>").unwrap();

    assert!(line.is_directive_only());
    assert_eq!(line.directives, vec![Directive::image(one_dot())]);
}

#[test]
fn an_image_with_no_width_asks_for_the_whole_paper_width() {
    assert!(with(&holding("logo", 50), "<image>logo</image>").is_err());
}

#[test]
fn passes_the_width_percentage_to_the_resolver() {
    assert_eq!(
        with(&holding("logo", 40), "<image width=40>logo</image>")
            .unwrap()
            .directives,
        vec![Directive::image(one_dot())]
    );
}

#[test]
fn refuses_an_image_sharing_its_line_with_text() {
    let thrown = with(&holding("logo", 100), "Logo: <image>logo</image>").unwrap_err();

    assert_eq!(thrown.code, error::INVALID_BLOCK_SCOPE);
    assert_eq!(thrown.column, 7);
}

#[test]
fn rejects_an_image_the_agent_does_not_hold() {
    let thrown = with(&holding("logo", 100), "<image>missing</image>").unwrap_err();

    assert_eq!(thrown.code, error::INVALID_TAG_ARGUMENT);
    assert_eq!(thrown.column, 1);
}

#[test]
fn rejects_an_image_when_no_resolver_was_supplied() {
    assert_eq!(
        refused("<image>logo</image>").code,
        error::INVALID_TAG_ARGUMENT
    );
}

#[test]
fn rejects_an_image_naming_nothing() {
    let thrown = with(&holding("logo", 100), "<image></image>").unwrap_err();

    assert_eq!(thrown.code, error::INVALID_TAG_ARGUMENT);
}

// Documents: several lines, tags that span them

#[test]
fn parses_one_line_per_newline() {
    let lines = doc("a\nb\n\nc");

    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0].spans[0].text, "a");
    assert_eq!(lines[3].spans[0].text, "c");
    assert!(lines[2].spans.is_empty());
}

#[test]
fn normalises_windows_line_endings() {
    assert_eq!(doc("a\r\nb").len(), 2);
}

#[test]
fn carries_a_bold_scope_across_lines() {
    let lines = doc("<bold>a\nb</bold>");

    assert!(lines[0].spans[0].style.bold());
    assert!(lines[1].spans[0].style.bold());
}

#[test]
fn carries_align_across_the_lines_it_owns() {
    let lines = doc("<align to=center>a\nb</align>\nc");

    assert_eq!(lines[0].align, Align::Center);
    assert_eq!(lines[1].align, Align::Center);
    assert_eq!(lines[2].align, Align::Left);
}

#[test]
fn lays_a_scope_out_over_several_lines_the_same_as_on_one_line() {
    let split = doc("<align to=center>\n<bold>a</bold>\n</align>");
    let flat = doc("<align to=center><bold>a</bold></align>");

    assert_eq!(flat.len(), split.len());
    assert_eq!(split.len(), 1);
    assert_eq!(split[0].spans[0].text, "a");
    assert_eq!(split[0].align, Align::Center);
}

#[test]
fn keeps_a_blank_line_written_inside_a_scope() {
    let lines = doc("<align to=center>\na\n\nb\n</align>");

    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].spans[0].text, "a");
    assert!(lines[1].spans.is_empty());
    assert_eq!(lines[2].spans[0].text, "b");
}

#[test]
fn reports_the_line_of_an_unclosed_tag() {
    let thrown = doc_refused("x\n  <bold>y\nz");

    assert_eq!(thrown.code, error::UNCLOSED_TAG);
    assert_eq!(thrown.line, 2);
    assert_eq!(thrown.column, 3);
}

#[test]
fn refuses_text_after_align_closes_on_the_same_line() {
    let thrown = doc_refused("<align to=center>a</align> b");

    assert_eq!(thrown.code, error::INVALID_ALIGN_SCOPE);
    assert_eq!(thrown.line, 1);
    assert_eq!(thrown.column, 27);
}

#[test]
fn refuses_align_opened_mid_line_on_a_later_line() {
    let thrown = doc_refused("ok\nx <align to=center>a</align>");

    assert_eq!(thrown.line, 2);
    assert_eq!(thrown.column, 3);
}

#[test]
fn trims_line_breaks_inside_an_image_reference() {
    let lines = parse_document("<image>\nlogo\n</image>", &logo_at_any_width()).unwrap();

    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].directives.len(), 1);
}

#[test]
fn resumes_ordinary_lines_after_a_block_that_spanned_several_lines() {
    let lines = parse_document("<image>\nlogo\n</image>\nafter", &logo_at_any_width()).unwrap();

    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1].spans[0].text, "after");
}

#[test]
fn reports_the_document_line_after_a_block_that_spanned_several_lines() {
    let thrown = parse_document(
        "<image>\nlogo\n</image>\nafter <blink>x</blink>",
        &logo_at_any_width(),
    )
    .unwrap_err();

    assert_eq!(thrown.line, 4);
}

#[test]
fn reports_a_multi_line_images_refusal_at_the_tag_that_opened_it() {
    let thrown = parse_document("<image>\nnosuch\n</image>", &logo_at_any_width()).unwrap_err();

    assert_eq!(thrown.code, error::INVALID_TAG_ARGUMENT);
    assert_eq!(thrown.line, 1);
    assert_eq!(thrown.column, 1);
    assert_eq!(thrown.detail.as_deref(), Some("image"));
}

#[test]
fn claims_a_multi_line_symbols_line_at_the_tag_that_opened_it() {
    let thrown = doc_refused("<qr>\nabc\n</qr> paid");

    assert_eq!(thrown.code, error::INVALID_BLOCK_SCOPE);
    assert_eq!(thrown.line, 1);
    assert_eq!(thrown.column, 1);
    assert_eq!(thrown.detail.as_deref(), Some("qr"));
}

#[test]
#[should_panic(expected = "parse takes one line")]
fn single_line_parse_refuses_a_document() {
    let _ = parse("a\nb", &NoImages);
}

#[test]
fn has_no_drawer_tag() {
    assert_eq!(refused("<drawer>").code, error::UNKNOWN_TAG);
}

// Fills

#[test]
fn records_a_fill_between_the_spans_it_separates() {
    let line = p("Coffee<fill>2.50");

    assert_eq!(texts(&line), vec!["Coffee", "2.50"]);
    assert_eq!(line.fills.len(), 1);
    assert_eq!(line.fills[0].after_spans(), 1);
    assert_eq!(line.fills[0].character(), " ");
    assert_eq!(line.fills[0].source_column(), 7);
}

#[test]
fn takes_a_fill_character_from_its_attribute() {
    assert_eq!(p("a<fill char=.>b").fills[0].character(), ".");
}

#[test]
fn accepts_a_fill_character_outside_the_basic_plane() {
    assert_eq!(p("a<fill char=🙂>b").fills[0].character(), "🙂");
}

#[test]
fn refuses_a_fill_character_that_is_not_exactly_one_character() {
    assert_eq!(refused("a<fill char=ab>b").code, error::INVALID_ATTRIBUTE);
}

#[test]
fn refuses_an_empty_fill_character() {
    assert_eq!(refused("a<fill char=>b").code, error::INVALID_ATTRIBUTE);
}

#[test]
fn refuses_a_closing_fill_tag() {
    assert_eq!(refused("a<fill>b</fill>").code, error::UNEXPECTED_CLOSE_TAG);
}

#[test]
fn captures_the_style_in_effect_where_the_fill_was_written() {
    assert!(
        p("<bold>Total<fill char=.>5.00</bold>").fills[0]
            .style()
            .bold()
    );
}

#[test]
fn records_several_fills_in_the_order_they_were_written() {
    let line = p("Qty<fill>Item<fill>Price");

    let positions: Vec<usize> = line.fills.iter().map(|f| f.after_spans()).collect();
    assert_eq!(positions, vec![1, 2]);
}

#[test]
fn refuses_a_fill_sharing_an_element_with_a_rule() {
    assert_eq!(refused("<hr><fill>").code, error::INVALID_RULE_SCOPE);
}

#[test]
fn refuses_a_fill_sharing_an_element_with_a_symbol() {
    assert_eq!(
        refused("<qr>abc</qr><fill>").code,
        error::INVALID_BLOCK_SCOPE
    );
}

#[test]
fn refuses_a_fill_inside_a_block() {
    assert_eq!(
        refused("<qr>a<fill>b</qr>").code,
        error::INVALID_BLOCK_SCOPE
    );
}

#[test]
fn refuses_a_fill_after_a_line_owning_tag_has_closed() {
    assert_eq!(
        refused("<align to=right>x</align><fill>").code,
        error::INVALID_ALIGN_SCOPE
    );
}

#[test]
fn permits_a_fill_inside_an_alignment() {
    let line = p("<align to=center>a<fill>b</align>");

    assert_eq!(line.align, Align::Center);
    assert_eq!(line.fills.len(), 1);
}

// Attributes

#[test]
fn reads_size_from_width_and_height_either_alone_leaving_the_other_at_one() {
    let both = p("<size width=2 height=3>a</size>").spans[0].style;
    assert_eq!(both.width_mult(), 2);
    assert_eq!(both.height_mult(), 3);
    assert_eq!(p("<size width=2>a</size>").spans[0].style.height_mult(), 1);
    assert_eq!(p("<size height=3>a</size>").spans[0].style.width_mult(), 1);
}

#[test]
fn matches_an_enum_value_ignoring_case() {
    assert_eq!(p("<align to=Center>a</align>").align, Align::Center);
    assert_eq!(p("<text font=b>a</text>").spans[0].style.font(), Font::B);
}

#[test]
fn reports_a_stored_font_as_server_rendered() {
    assert_eq!(
        refused("<text font=mono size=32>a</text>").code,
        error::SERVER_RENDERED
    );
}

#[test]
fn reads_the_directives_from_their_attributes() {
    assert_eq!(
        p("<cut mode=partial>").directives[0],
        Directive::Cut(CutMode::Partial)
    );
    assert_eq!(p("<cut>").directives[0], Directive::Cut(CutMode::Full));
    assert_eq!(p("<feed lines=3>").directives[0], Directive::Feed(3));
    assert_eq!(p("a<fill char=.>b").fills[0].character(), ".");
    assert_eq!(p("a<fill>b").fills[0].character(), " ");
}

#[test]
fn reads_the_blocks_shapes_from_their_attributes() {
    assert_eq!(
        p("<qr size=8>x</qr>").directives[0],
        Directive::qr("x".to_string(), 8).unwrap()
    );
    assert_eq!(pdf417(&p("<pdf417 level=4>x</pdf417>")).1, 4);
    assert_eq!(
        p("<barcode type=ean13>5901234123457</barcode>").directives[0],
        Directive::barcode(BarcodeSystem::Ean13, "5901234123457".to_string()).unwrap()
    );
    let thrown = refused("<barcode>1</barcode>");
    assert_eq!(thrown.detail.as_deref(), Some("type"));
}

// Indentation

#[test]
fn drops_indentation_before_a_tag_and_keeps_its_column_exact() {
    let line = p("  <bold>a</bold>");

    assert_eq!(line.spans.len(), 1);
    assert_eq!(line.spans[0].text, "a");
    assert_eq!(line.spans[0].source_column, 9);
}

#[test]
fn lets_an_indented_align_own_its_line() {
    assert_eq!(p("\t<align to=center>a</align>").align, Align::Center);
}

#[test]
fn keeps_indentation_before_text() {
    assert_eq!(p("  - no onion").plain_text(), "  - no onion");
}

#[test]
fn drops_indentation_and_the_newline_before_a_closing_tag_on_a_later_line() {
    let lines = doc("<bold>a\n  </bold>");

    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].spans[0].text, "a");
}

// Margin and pad

/// The room the one block on a line was asked for.
fn spacing(line: &Line) -> Spacing {
    match &line.directives[0] {
        Directive::Qr { spacing, .. }
        | Directive::Barcode { spacing, .. }
        | Directive::Pdf417 { spacing, .. }
        | Directive::Image { spacing, .. } => *spacing,
        other => panic!("not a block: {other:?}"),
    }
}

#[test]
fn reads_the_margin_shorthand_in_css_order_and_lets_a_side_beat_it() {
    let room = spacing(&p("<qr margin-left=6 margin=12,24>a</qr>"));

    assert_eq!(
        room,
        Spacing {
            before: 12,
            after: Some(12),
            left: 6,
            right: 24,
        }
    );
}

#[test]
fn adds_a_pad_to_the_margin_and_reads_a_negative_side_as_no_room() {
    let room = spacing(&p("<pdf417 margin=-30,6 pad-top=12 pad-left=6>a</pdf417>"));

    assert_eq!(
        room,
        Spacing {
            before: 0,
            after: Some(0),
            left: 12,
            right: 6,
        }
    );
}

#[test]
fn leaves_a_side_nothing_set_to_the_renderer_default() {
    let room = spacing(&p("<barcode type=CODE128 margin-top=30>AB</barcode>"));

    assert_eq!(room.before, 30);
    assert_eq!(room.after, None);
    assert_eq!(spacing(&p("<qr>a</qr>")), Spacing::DEFAULT);
}

#[test]
fn reads_every_side_of_an_image_for_the_compiler_to_check() {
    let line = with(&logo_at_any_width(), "<image margin=6,24>logo</image>").unwrap();

    assert_eq!(
        spacing(&line),
        Spacing {
            before: 6,
            after: Some(6),
            left: 24,
            right: 24,
        }
    );
}

#[test]
fn refuses_room_the_console_has_no_way_to_give() {
    let rule = refused("<hr margin=6>");
    assert_eq!(rule.code, error::INVALID_ATTRIBUTE);
    assert_eq!(rule.column, 5);
    assert_eq!(
        rule.message,
        "<hr> margin applies to a rule drawn inside a block or in a stored font, not to one the printer prints on its own line"
    );

    let text = refused("<text font=b pad=6>a</text>");
    assert_eq!(text.column, 14);
    assert_eq!(
        text.message,
        "<text> pad applies to a stored font, or to the printer's own on a line drawn as a picture, not to text the printer prints as characters"
    );

    // The server draws a line holding an image beside text, but this console prints the text as
    // characters, so the room is refused here before the image is read.
    let beside = refused("<text font=a margin=6>x</text> <image>logo</image>");
    assert_eq!(beside.column, 14);
    assert_eq!(beside.detail.as_deref(), Some("margin"));
}
