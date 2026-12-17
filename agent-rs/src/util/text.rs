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
