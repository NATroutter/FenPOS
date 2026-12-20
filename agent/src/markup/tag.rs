//! The complete set of markup tags.
//!
//! The registry is closed so that an unrecognised tag is always a client error with a clear
//! message, never a silently ignored token that would print as literal text.
//!
//! `<drawer>` is a tag on the server and deliberately not one here. Markup parsed on this side
//! comes from the agent's own console and its test page, neither of which has any business
//! firing a cash drawer. Leaving the tag out makes that unreachable rather than merely unwritten.

use super::attributes::{AttributeSpec, AttributeTable};
use crate::enums::{Align, BarcodeSystem};

/// Room outside an element's ink, in dots: 30 is one printed line and 12 is one column. A negative
/// value takes blank space away instead, and never more than the element has.
pub const MARGIN: Spacing = Spacing {
    name: "margin",
    sides: ["margin-top", "margin-right", "margin-bottom", "margin-left"],
    min: -240,
    max: 240,
};

/// Room inside an element's border, in dots. An element with no border of its own has no inside to
/// pad, so there it is room outside the ink, added to the margin.
pub const PAD: Spacing = Spacing {
    name: "pad",
    sides: ["pad-top", "pad-right", "pad-bottom", "pad-left"],
    min: 0,
    max: 240,
};

/// One of the two ways of setting the room around an element: its shorthand, the names that set one
/// side each, in the order the shorthand lists them, and the bounds every one of them takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spacing {
    pub name: &'static str,
    pub sides: [&'static str; 4],
    pub min: i32,
    pub max: i32,
}

/// The shorthand and the four sides of both `margin` and `pad`, in declaration order.
fn spacing_attributes() -> AttributeTable {
    let mut table = Vec::with_capacity(10);
    for spacing in [MARGIN, PAD] {
        table.push((spacing.name, AttributeSpec::sides(spacing.min, spacing.max)));
        for side in spacing.sides {
            table.push((side, AttributeSpec::integer(spacing.min, spacing.max)));
        }
    }
    table
}

/// Whether an attribute is one of `margin`, `pad` or a side of either.
pub fn is_spacing(name: &str) -> bool {
    [MARGIN, PAD]
        .iter()
        .any(|spacing| spacing.name == name || spacing.sides.contains(&name))
}

/// Whether a tag wraps content or stands alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Opens with `<name>` and must be closed with `</name>`.
    Paired,
    /// Stands alone, so writing `</name>` for one is an error.
    Void,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tag {
    Bold,
    Underline,
    Invert,
    Size,
    Text,
    Align,
    Wrap,
    Nowrap,
    Fill,
    Cut,
    Feed,
    Hr,
    Qr,
    Barcode,
    Pdf417,
    Image,
}

impl Tag {
    /// Every tag in declaration order.
    pub const ALL: &'static [Tag] = &[
        Tag::Bold,
        Tag::Underline,
        Tag::Invert,
        Tag::Size,
        Tag::Text,
        Tag::Align,
        Tag::Wrap,
        Tag::Nowrap,
        Tag::Fill,
        Tag::Cut,
        Tag::Feed,
        Tag::Hr,
        Tag::Qr,
        Tag::Barcode,
        Tag::Pdf417,
        Tag::Image,
    ];

    /// The lowercase name as written in markup.
    pub fn tag_name(self) -> &'static str {
        match self {
            Tag::Bold => "bold",
            Tag::Underline => "underline",
            Tag::Invert => "invert",
            Tag::Size => "size",
            Tag::Text => "text",
            Tag::Align => "align",
            Tag::Wrap => "wrap",
            Tag::Nowrap => "nowrap",
            Tag::Fill => "fill",
            Tag::Cut => "cut",
            Tag::Feed => "feed",
            Tag::Hr => "hr",
            Tag::Qr => "qr",
            Tag::Barcode => "barcode",
            Tag::Pdf417 => "pdf417",
            Tag::Image => "image",
        }
    }

    pub fn kind(self) -> Kind {
        match self {
            Tag::Fill | Tag::Cut | Tag::Feed | Tag::Hr => Kind::Void,
            _ => Kind::Paired,
        }
    }

    /// What each attribute this tag accepts takes, by lowercase name, in declaration order.
    pub fn attributes(self) -> AttributeTable {
        match self {
            Tag::Bold | Tag::Invert | Tag::Wrap | Tag::Nowrap => Vec::new(),
            Tag::Underline => vec![("weight", AttributeSpec::integer(1, 2))],
            Tag::Size => vec![
                ("width", AttributeSpec::integer(1, 8)),
                ("height", AttributeSpec::integer(1, 8)),
            ],
            Tag::Text => with_spacing(vec![
                ("font", AttributeSpec::text(64).mark_required()),
                ("size", AttributeSpec::integer(8, 4096)),
            ]),
            Tag::Align => {
                let names: Vec<&'static str> = Align::ALL.iter().map(|a| a.wire()).collect();
                vec![("to", AttributeSpec::one_of(&names).mark_required())]
            }
            Tag::Fill => vec![("char", AttributeSpec::character())],
            Tag::Hr => with_spacing(vec![("char", AttributeSpec::character())]),
            Tag::Cut => vec![("mode", AttributeSpec::one_of(&["full", "partial"]))],
            Tag::Feed => vec![("lines", AttributeSpec::integer(1, 255).mark_required())],
            Tag::Qr => with_spacing(vec![("size", AttributeSpec::integer(1, 16))]),
            Tag::Barcode => {
                let names: Vec<&'static str> =
                    BarcodeSystem::ALL.iter().map(|b| b.wire()).collect();
                with_spacing(vec![(
                    "type",
                    AttributeSpec::one_of(&names).mark_required(),
                )])
            }
            Tag::Pdf417 => with_spacing(vec![("level", AttributeSpec::integer(0, 8))]),
            Tag::Image => with_spacing(vec![("width", AttributeSpec::integer(1, 100))]),
        }
    }

    /// Whether this tag encloses data rather than text to be printed.
    ///
    /// The block tags are paired like a styling tag but behave nothing like one: what they enclose
    /// is the payload of a symbology or the name of a stored image, so it is captured verbatim
    /// into a directive instead of becoming styled spans.
    pub fn is_block(self) -> bool {
        matches!(self, Tag::Qr | Tag::Barcode | Tag::Pdf417 | Tag::Image)
    }

    /// The `margin` or `pad` attribute a refusal of them all names: the first of them written, in
    /// the order this tag's table declares them, as the server names it.
    pub fn spacing_written(
        self,
        written: &crate::markup::attributes::Attributes,
    ) -> Option<&'static str> {
        self.attributes()
            .into_iter()
            .map(|(name, _)| name)
            .find(|name| is_spacing(name) && written.has(name))
    }

    /// Resolves a tag by the name written in markup, ignoring case.
    pub fn by_name(name: &str) -> Option<Tag> {
        if name.is_empty() {
            return None;
        }
        Tag::ALL
            .iter()
            .copied()
            .find(|tag| tag.tag_name().eq_ignore_ascii_case(name))
    }
}

/// A tag's own attributes followed by `margin`, `pad` and their sides.
fn with_spacing(mut table: AttributeTable) -> AttributeTable {
    table.extend(spacing_attributes());
    table
}
