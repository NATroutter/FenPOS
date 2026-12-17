use std::fmt::Write;

/// Renders text this agent did not choose so it cannot forge a log line or a colour token.
///
/// Control characters and `{` become `\uXXXX`. Removing the brace is what makes a colour
/// token impossible, doubling it would still leave the token for a substring replace.
pub fn safe(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        let code = ch as u32;
        let control = code < 0x20 || code == 0x7F || (0x80..=0x9F).contains(&code);
        if control || ch == '{' {
            let _ = write!(out, "\\u{code:04X}");
        } else {
            out.push(ch);
        }
    }
    out
}

/// Whitespace as the operator-facing checks define it: ASCII tab through carriage return, the
/// information separators U+001C to U+001F, and the Unicode space, line and paragraph separators
/// except the non-breaking ones (U+00A0, U+2007, U+202F).
pub fn is_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'..='\u{000D}'
            | '\u{001C}'..='\u{0020}'
            | '\u{1680}'
            | '\u{2000}'..='\u{2006}'
            | '\u{2008}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

/// Whether `value` is empty or holds only [`is_whitespace`] characters.
pub fn is_blank(value: &str) -> bool {
    value.chars().all(is_whitespace)
}

/// Removes leading and trailing [`is_whitespace`] characters.
pub fn strip(value: &str) -> &str {
    value.trim_matches(is_whitespace)
}

/// Removes leading and trailing characters up to and including U+0020, which covers the space
/// and every ASCII control character.
pub fn trim_controls(value: &str) -> &str {
    value.trim_matches(|ch: char| ch <= ' ')
}
