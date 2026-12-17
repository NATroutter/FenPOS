use fenpos_agent::util::text::safe;

#[test]
fn renders_control_characters_as_their_code_points() {
    assert_eq!("a\\u000Ab", safe("a\nb"));
    assert_eq!("a\\u001Bb", safe("a\u{001B}b"));
    assert_eq!("a\\u0000b", safe("a\u{0000}b"));
    assert_eq!("a\\u007Fb", safe("a\u{007F}b"));
    assert_eq!("a\\u009Bb", safe("a\u{009B}b"));
}

#[test]
fn escapes_a_brace_so_a_colour_token_cannot_be_forged() {
    assert_eq!("\\u007BRED}", safe("{RED}"));
    assert_eq!("2 \\u007B 3", safe("2 { 3"));
}

#[test]
fn leaves_no_colour_token_for_a_substring_replace_to_find() {
    for token in ["{RED}", "{GREEN}", "{RESET}", "a {YELLOW} b"] {
        assert!(!safe(token).contains('{'), "{token}");
    }
}

#[test]
fn leaves_ordinary_text_alone() {
    assert_eq!("USB Serial (ch340)", safe("USB Serial (ch340)"));
    assert_eq!("Ravintola Kahvila", safe("Ravintola Kahvila"));
    assert_eq!("Ravintola Kahvilä, Töölö", safe("Ravintola Kahvilä, Töölö"));
}

#[test]
fn counts_utf16_code_units() {
    assert_eq!(0, fenpos_agent::util::utf16::len(""));
    assert_eq!(3, fenpos_agent::util::utf16::len("äö€"));
    assert_eq!(2, fenpos_agent::util::utf16::len("\u{1F600}"));
}
