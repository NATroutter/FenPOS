//! Checks that every character of a line can be represented in the device's codepage.
//!
//! This runs before any text reaches the renderer, because encoding substitutes `?` and
//! cannot say which character was lost. Checking here is what makes an exact
//! `unsupported_character` error possible.

use std::fmt;

use super::codepage::can_encode;
use crate::enums::{Codepage, UnsupportedPolicy};
use crate::markup::model::{Fill, Line, Span};

/// Stable code placed in the API response's `error` field.
pub const API_CODE: &str = "unsupported_character";

const REPLACEMENT: char = '?';

/// A character the device's codepage cannot represent under the reject policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedCharacter {
    character: String,
    column: usize,
    codepage: Codepage,
}

impl UnsupportedCharacter {
    pub fn new(character: String, column: usize, codepage: Codepage) -> Self {
        UnsupportedCharacter {
            character,
            column,
            codepage,
        }
    }

    /// The whole offending character.
    pub fn character(&self) -> &str {
        &self.character
    }

    /// 1-based column within the original element.
    pub fn column(&self) -> usize {
        self.column
    }

    pub fn codepage(&self) -> Codepage {
        self.codepage
    }
}

impl fmt::Display for UnsupportedCharacter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Character '{}' at column {} is not available in codepage {}",
            self.character,
            self.column,
            self.codepage.wire()
        )
    }
}

impl std::error::Error for UnsupportedCharacter {}

/// Applies the device's unsupported-character policy to a line.
pub fn validate(
    line: Line,
    cp: Codepage,
    policy: UnsupportedPolicy,
) -> Result<Line, UnsupportedCharacter> {
    let mut converted: Vec<Span> = Vec::with_capacity(line.spans.len());
    // How many spans survive before each original index, so a fill recorded against the
    // parser's numbering still sits between the same two words after a span is dropped.
    // One entry longer than the spans, because a fill may sit after the last one.
    let mut survivors: Vec<usize> = Vec::with_capacity(line.spans.len() + 1);

    for span in &line.spans {
        survivors.push(converted.len());
        let text = convert(span, cp, policy)?;
        // A span stripped to nothing is dropped so later stages never see a zero-width run.
        if !text.is_empty() {
            converted.push(span.with_text(text));
        }
    }
    survivors.push(converted.len());

    let mut fills: Vec<Fill> = Vec::with_capacity(line.fills.len());
    for fill in &line.fills {
        let character = convert_character(fill, cp, policy)?;
        // A fill whose character cannot be printed is dropped, and the slack it would have
        // taken falls to the fills that remain.
        if !character.is_empty() {
            let after = survivors
                .get(fill.after_spans())
                .copied()
                .unwrap_or(converted.len());
            let replaced = fill
                .with_character(character)
                .expect("a fill character is a single code point or was emptied above");
            fills.push(replaced.with_after_spans(after));
        }
    }

    Ok(Line {
        align: line.align,
        wrap: line.wrap,
        spans: converted,
        fills,
        directives: line.directives,
    })
}

/// Applies the policy to a fill's character before it is expanded, so the caller hears about
/// the one character they wrote at the column they wrote it.
fn convert_character(
    fill: &Fill,
    cp: Codepage,
    policy: UnsupportedPolicy,
) -> Result<String, UnsupportedCharacter> {
    if fill.character().chars().all(|c| can_encode(cp, c)) {
        return Ok(fill.character().to_string());
    }
    match policy {
        UnsupportedPolicy::Reject => Err(UnsupportedCharacter::new(
            fill.character().to_string(),
            fill.source_column(),
            cp,
        )),
        UnsupportedPolicy::Replace => Ok(REPLACEMENT.to_string()),
        UnsupportedPolicy::Strip => Ok(String::new()),
    }
}

fn convert(
    span: &Span,
    cp: Codepage,
    policy: UnsupportedPolicy,
) -> Result<String, UnsupportedCharacter> {
    let mut out = String::with_capacity(span.text.len());
    let mut offset = 0usize;
    for c in span.text.chars() {
        if can_encode(cp, c) {
            out.push(c);
        } else {
            match policy {
                UnsupportedPolicy::Reject => {
                    return Err(UnsupportedCharacter::new(
                        c.to_string(),
                        span.column_at(offset),
                        cp,
                    ));
                }
                UnsupportedPolicy::Replace => out.push(REPLACEMENT),
                UnsupportedPolicy::Strip => {}
            }
        }
        offset += c.len_utf16();
    }
    Ok(out)
}
