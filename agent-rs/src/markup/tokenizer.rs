//! Reads a whole document into tokens before anything is parsed.
//!
//! Every refusal about how markup is written (an unterminated tag, a malformed attribute, a
//! control character) is made here, over the whole document, before any tag means anything. That
//! order is what makes a syntax error on a later line win over a value error on an earlier one,
//! on both sides of the link.
//!
//! The server's tokenizer also substitutes variables. The agent has none, so a brace is ordinary
//! text.
//!
//! The source is walked as UTF-16 units so that every column matches the one the Java agent and
//! the server report, including after a character outside the basic plane.

use super::attributes::RawAttribute;
use super::error::{self, MarkupError};

/// The escapes the language knows, each with what it stands for. Any other ampersand is text.
const ENTITIES: [(&str, &str); 4] = [
    ("&lt;", "<"),
    ("&amp;", "&"),
    ("&lbrace;", "{"),
    ("&quot;", "\""),
];

const CONTROL_MESSAGE: &str =
    "Control characters cannot be printed; use markup tags for formatting";

const UNTERMINATED_MESSAGE: &str = "Unterminated tag; write &lt; for a literal '<'";

/// One piece of a document as the tokenizer read it.
///
/// A text run and an entity are separate tokens so that every token's column is exact: an entity
/// occupies more source characters than it produces. Lines and columns are 1-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkupToken {
    /// Printable text. `entity` is set for one decoded entity rather than a run of written characters.
    Text {
        text: String,
        entity: bool,
        line: usize,
        column: usize,
    },
    /// An opening tag, its name as written and its attributes in the order written.
    Open {
        name: String,
        attributes: Vec<RawAttribute>,
        line: usize,
        column: usize,
    },
    /// A closing tag, its name as written.
    Close {
        name: String,
        line: usize,
        column: usize,
    },
    /// The end of a line of the document.
    Break { line: usize, column: usize },
}

impl MarkupToken {
    pub fn line(&self) -> usize {
        match self {
            MarkupToken::Text { line, .. }
            | MarkupToken::Open { line, .. }
            | MarkupToken::Close { line, .. }
            | MarkupToken::Break { line, .. } => *line,
        }
    }

    pub fn column(&self) -> usize {
        match self {
            MarkupToken::Text { column, .. }
            | MarkupToken::Open { column, .. }
            | MarkupToken::Close { column, .. }
            | MarkupToken::Break { column, .. } => *column,
        }
    }
}

/// Reads a document into tokens, failing at the first place the markup is malformed.
///
/// `source` has its `\r\n` already normalised to `\n`.
pub fn tokenize(source: &str) -> Result<Vec<MarkupToken>, MarkupError> {
    Tokenizer::new(source).run()
}

/// Replaces each entity in an attribute value with the character it stands for.
///
/// Runs after the value's extent is known, so an entity never decides where a value ends: none of
/// them contains a space, a `>` or a `"`. Any `&` that begins no entity is kept.
pub fn decode_entities(value: &str) -> String {
    if !value.contains('&') {
        return value.to_string();
    }
    let mut decoded = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(first) = rest.chars().next() {
        let entity = if first == '&' {
            ENTITIES.iter().find(|(name, _)| rest.starts_with(name))
        } else {
            None
        };
        match entity {
            Some((name, replacement)) => {
                decoded.push_str(replacement);
                rest = &rest[name.len()..];
            }
            None => {
                decoded.push(first);
                rest = &rest[first.len_utf8()..];
            }
        }
    }
    decoded
}

struct Tokenizer {
    source: Vec<u16>,
    tokens: Vec<MarkupToken>,
    pending: Vec<u16>,
    index: usize,
    line: usize,
    line_start: usize,
    pending_column: usize,
}

impl Tokenizer {
    fn new(source: &str) -> Self {
        Tokenizer {
            source: source.encode_utf16().collect(),
            tokens: Vec::new(),
            pending: Vec::new(),
            index: 0,
            line: 1,
            line_start: 0,
            pending_column: 1,
        }
    }

    fn run(mut self) -> Result<Vec<MarkupToken>, MarkupError> {
        self.skip_indentation();
        while self.index < self.source.len() {
            let current = self.source[self.index];
            if current == b'\n' as u16 {
                self.end_line();
            } else if current == b'<' as u16 {
                self.read_tag()?;
            } else if current == b'&' as u16 {
                self.read_entity()?;
            } else {
                self.read_text(current)?;
            }
        }
        self.flush();
        Ok(self.tokens)
    }

    fn column(&self) -> usize {
        self.index - self.line_start + 1
    }

    fn sub(&self, from: usize, to: usize) -> String {
        String::from_utf16_lossy(&self.source[from..to])
    }

    fn index_of(&self, unit: u8, from: usize) -> Option<usize> {
        self.source[from.min(self.source.len())..]
            .iter()
            .position(|&u| u == unit as u16)
            .map(|offset| from + offset)
    }

    fn starts_with_at(&self, at: usize, text: &str) -> bool {
        let wanted = text.as_bytes();
        self.source.len() >= at + wanted.len()
            && self.source[at..at + wanted.len()]
                .iter()
                .zip(wanted)
                .all(|(&unit, &byte)| unit == byte as u16)
    }

    fn entity_at(&self, at: usize) -> Option<(&'static str, &'static str)> {
        ENTITIES
            .iter()
            .copied()
            .find(|(name, _)| self.starts_with_at(at, name))
    }

    fn end_line(&mut self) {
        self.flush();
        let column = self.column();
        self.tokens.push(MarkupToken::Break {
            line: self.line,
            column,
        });
        self.index += 1;
        self.line += 1;
        self.line_start = self.index;
        self.skip_indentation();
    }

    /// Skips whitespace between the start of a line and a tag.
    ///
    /// Indentation is for whoever reads the markup, not for the paper. Only a run that ends at a
    /// `<` is skipped, so a line that starts with text keeps every space, and a tab before text
    /// is still refused as the control character it is.
    fn skip_indentation(&mut self) {
        let mut at = self.index;
        while at < self.source.len() && is_space(self.source[at]) {
            at += 1;
        }
        if at > self.index && at < self.source.len() && self.source[at] == b'<' as u16 {
            self.index = at;
        }
    }

    fn read_text(&mut self, current: u16) -> Result<(), MarkupError> {
        if is_control(current) {
            return Err(MarkupError::new(
                error::CONTROL_CHARACTER,
                self.line,
                self.column(),
                Some(format!("U+{:04X}", current)),
                CONTROL_MESSAGE,
            ));
        }
        if self.pending.is_empty() {
            self.pending_column = self.column();
        }
        self.pending.push(current);
        self.index += 1;
        Ok(())
    }

    fn flush(&mut self) {
        if !self.pending.is_empty() {
            let text = String::from_utf16_lossy(&self.pending);
            self.tokens.push(MarkupToken::Text {
                text,
                entity: false,
                line: self.line,
                column: self.pending_column,
            });
            self.pending.clear();
        }
    }

    fn read_entity(&mut self) -> Result<(), MarkupError> {
        let Some((name, replacement)) = self.entity_at(self.index) else {
            return self.read_text(b'&' as u16);
        };
        self.flush();
        let column = self.column();
        self.tokens.push(MarkupToken::Text {
            text: replacement.to_string(),
            entity: true,
            line: self.line,
            column,
        });
        self.index += name.len();
        Ok(())
    }

    fn read_tag(&mut self) -> Result<(), MarkupError> {
        let start = self.index;
        let column = self.column();
        self.flush();

        // A tag with no `>` left on its line is unterminated, whatever the rest of it looks like, so
        // `<bold x` is reported as the unterminated tag it is rather than as a malformed attribute.
        match self.index_of(b'>', start) {
            Some(terminator) if terminator <= self.line_end() => {}
            _ => return Err(self.unterminated(start, column)),
        }

        let mut at = start + 1;
        let closing = at < self.source.len() && self.source[at] == b'/' as u16;
        if closing {
            at += 1;
        }

        let name_start = at;
        while at < self.source.len() && is_name_char(self.source[at]) {
            at += 1;
        }
        // Kept as written: a refusal echoes the author's spelling, and resolving a tag ignores case.
        let name = self.sub(name_start, at);
        if name.is_empty() {
            return Err(self.unterminated(start, column));
        }

        if closing {
            if at >= self.source.len() || self.source[at] != b'>' as u16 {
                return Err(self.unterminated(start, column));
            }
            self.tokens.push(MarkupToken::Close {
                name,
                line: self.line,
                column,
            });
            self.index = at + 1;
            return Ok(());
        }

        let mut attributes = Vec::new();
        while at < self.source.len() && self.source[at] != b'>' as u16 {
            let current = self.source[at];
            if current == b'\n' as u16 {
                return Err(self.unterminated(start, column));
            }
            if is_space(current) {
                at += 1;
                continue;
            }
            let key_column = at - self.line_start + 1;
            let key_start = at;
            while at < self.source.len() && is_name_char(self.source[at]) {
                at += 1;
            }
            let key = self.sub(key_start, at).to_ascii_lowercase();
            if key.is_empty() || at >= self.source.len() || self.source[at] != b'=' as u16 {
                let shown = if key.is_empty() {
                    self.sub(key_start, key_start + 1)
                } else {
                    key
                };
                return Err(MarkupError::new(
                    error::UNKNOWN_ATTRIBUTE,
                    self.line,
                    key_column,
                    Some(shown),
                    format!("<{}> attributes are written key=value", name),
                ));
            }
            at += 1;
            let value_units: &[u16];
            if at < self.source.len() && self.source[at] == b'"' as u16 {
                match self.index_of(b'"', at + 1) {
                    Some(close) if close <= self.line_end() => {
                        value_units = &self.source[at + 1..close];
                        at = close + 1;
                    }
                    _ => return Err(self.unterminated(start, column)),
                }
            } else {
                let value_start = at;
                while at < self.source.len()
                    && !is_space(self.source[at])
                    && self.source[at] != b'>' as u16
                    && self.source[at] != b'\n' as u16
                {
                    at += 1;
                }
                value_units = &self.source[value_start..at];
            }
            if value_units.iter().any(|&unit| is_control(unit)) {
                return Err(MarkupError::new(
                    error::CONTROL_CHARACTER,
                    self.line,
                    key_column,
                    Some(key),
                    CONTROL_MESSAGE,
                ));
            }
            attributes.push(RawAttribute {
                name: key,
                value: decode_entities(&String::from_utf16_lossy(value_units)),
                column: key_column,
            });
        }
        if at >= self.source.len() || self.source[at] != b'>' as u16 {
            return Err(self.unterminated(start, column));
        }

        self.tokens.push(MarkupToken::Open {
            name,
            attributes,
            line: self.line,
            column,
        });
        self.index = at + 1;
        Ok(())
    }

    fn unterminated(&self, start: usize, column: usize) -> MarkupError {
        MarkupError::new(
            error::UNKNOWN_TAG,
            self.line,
            column,
            Some(self.sub(start, self.line_end())),
            UNTERMINATED_MESSAGE,
        )
    }

    fn line_end(&self) -> usize {
        self.index_of(b'\n', self.index)
            .unwrap_or(self.source.len())
    }
}

fn is_space(unit: u16) -> bool {
    unit == b' ' as u16 || unit == b'\t' as u16
}

fn is_name_char(unit: u16) -> bool {
    matches!(unit, 0x61..=0x7A | 0x41..=0x5A | 0x30..=0x39)
        || unit == b'_' as u16
        || unit == b'-' as u16
}

/// Whether a character would be consumed by the printer as a command rather than printed:
/// C0 (tab included, whose effect depends on tab stops the agent does not manage), DEL and C1.
/// `\n` is not one, because it ends a line.
fn is_control(unit: u16) -> bool {
    (unit < 0x20 && unit != b'\n' as u16) || (0x7F..=0x9F).contains(&unit)
}
