//! The one error every markup stage reports, with where in the document it happened.

use std::fmt;

/// A tag name that is not in the registry, or a tag that was never terminated.
pub const UNKNOWN_TAG: &str = "unknown_tag";
/// A paired tag opened but never closed before the element ended.
pub const UNCLOSED_TAG: &str = "unclosed_tag";
/// A closing tag with no matching open tag, or one closing the wrong tag.
pub const UNEXPECTED_CLOSE_TAG: &str = "unexpected_close_tag";
/// What a tag encloses is missing or malformed.
pub const INVALID_TAG_ARGUMENT: &str = "invalid_tag_argument";
/// An alignment tag that does not enclose the whole element, or a second one.
pub const INVALID_ALIGN_SCOPE: &str = "invalid_align_scope";
/// A wrap tag that does not enclose the whole element, or a second one.
pub const INVALID_WRAP_SCOPE: &str = "invalid_wrap_scope";
/// A rule tag sharing an element with other content.
pub const INVALID_RULE_SCOPE: &str = "invalid_rule_scope";
/// A block tag sharing an element with other content, or containing markup rather than data.
pub const INVALID_BLOCK_SCOPE: &str = "invalid_block_scope";
/// An attribute the tag does not declare.
pub const UNKNOWN_ATTRIBUTE: &str = "unknown_attribute";
/// An attribute that is required and missing, set twice, or outside what the tag accepts.
pub const INVALID_ATTRIBUTE: &str = "invalid_attribute";
/// A character that the printer would interpret as a command.
pub const CONTROL_CHARACTER: &str = "control_character";
/// A tag the server draws into a raster, which the agent cannot render.
pub const SERVER_RENDERED: &str = "server_rendered";

/// A document that cannot be parsed, with the 1-based line and column where the problem starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkupError {
    /// The stable machine-readable code returned in the API's `error` field.
    pub code: &'static str,
    pub line: usize,
    pub column: usize,
    /// The offending token or character, when there is one.
    pub detail: Option<String>,
    pub message: String,
}

impl MarkupError {
    pub fn new(
        code: &'static str,
        line: usize,
        column: usize,
        detail: Option<String>,
        message: impl Into<String>,
    ) -> Self {
        MarkupError {
            code,
            line,
            column,
            detail,
            message: message.into(),
        }
    }
}

impl fmt::Display for MarkupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MarkupError {}
