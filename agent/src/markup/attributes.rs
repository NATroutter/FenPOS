//! Checks a tag's attributes against its table.
//!
//! Attributes are checked one at a time in the order written: unknown, then set twice, then the
//! value. Required ones are checked after all of them. A bad value points at its own key's column.
//! A missing one has no column of its own and points at the tag.

use std::collections::{HashMap, HashSet};

use super::error::{self, MarkupError};
use crate::util::utf16;

/// An attribute as the tokenizer read it, before it is checked against its tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawAttribute {
    /// The key, lower-cased.
    pub name: String,
    /// The value with its entities decoded.
    pub value: String,
    /// The 1-based column the key starts at.
    pub column: usize,
}

impl RawAttribute {
    pub fn new(name: &str, value: &str, column: usize) -> Self {
        RawAttribute {
            name: name.to_string(),
            value: value.to_string(),
            column,
        }
    }
}

/// What one attribute accepts, and whether its tag can do without it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttributeSpec {
    /// A whole number within bounds.
    Integer { min: i32, max: i32, required: bool },
    /// One of a fixed set, matched ignoring case and read back in the set's own spelling.
    Enum {
        values: Vec<&'static str>,
        required: bool,
    },
    /// Free text of bounded length, counted in UTF-16 units. Written empty, it counts as left off.
    Text { max_length: usize, required: bool },
    /// Exactly one character, counted in code points.
    Char { required: bool },
    /// One to four whole numbers within bounds, separated by commas, read the way CSS reads
    /// `margin`: one sets every side, two set the top and bottom then the left and right, three set
    /// the top, the left and right, then the bottom, and four go round from the top. Kept as all four,
    /// top first, as `t,r,b,l`.
    Sides { min: i32, max: i32, required: bool },
}

impl AttributeSpec {
    pub fn integer(min: i32, max: i32) -> Self {
        AttributeSpec::Integer {
            min,
            max,
            required: false,
        }
    }

    pub fn one_of(values: &[&'static str]) -> Self {
        AttributeSpec::Enum {
            values: values.to_vec(),
            required: false,
        }
    }

    pub fn text(max_length: usize) -> Self {
        AttributeSpec::Text {
            max_length,
            required: false,
        }
    }

    pub fn character() -> Self {
        AttributeSpec::Char { required: false }
    }

    pub fn sides(min: i32, max: i32) -> Self {
        AttributeSpec::Sides {
            min,
            max,
            required: false,
        }
    }

    /// Whether the tag means nothing without this attribute, so leaving it off is refused.
    pub fn required(&self) -> bool {
        match self {
            AttributeSpec::Integer { required, .. }
            | AttributeSpec::Enum { required, .. }
            | AttributeSpec::Text { required, .. }
            | AttributeSpec::Sides { required, .. }
            | AttributeSpec::Char { required } => *required,
        }
    }

    /// The same spec, but one the tag cannot do without.
    pub fn mark_required(mut self) -> Self {
        match &mut self {
            AttributeSpec::Integer { required, .. }
            | AttributeSpec::Enum { required, .. }
            | AttributeSpec::Text { required, .. }
            | AttributeSpec::Sides { required, .. }
            | AttributeSpec::Char { required } => *required = true,
        }
        self
    }
}

/// What a tag declares: attribute names with their specs, in the order the tag lists them.
/// Required attributes are checked in this order.
pub type AttributeTable = Vec<(&'static str, AttributeSpec)>;

/// One attribute's value after checking: integers as numbers, everything else as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttributeValue {
    Integer(i32),
    Text(String),
}

/// A tag's attributes after they were checked, each with the column its key was written at.
///
/// An attribute that was left off, or a text attribute written empty, has no entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attributes {
    pub values: HashMap<String, AttributeValue>,
    pub columns: HashMap<String, usize>,
}

impl Attributes {
    pub fn has(&self, name: &str) -> bool {
        self.values.contains_key(name)
    }

    pub fn integer(&self, name: &str, fallback: i32) -> i32 {
        match self.values.get(name) {
            Some(AttributeValue::Integer(value)) => *value,
            _ => fallback,
        }
    }

    pub fn string(&self, name: &str) -> Option<&str> {
        match self.values.get(name) {
            Some(AttributeValue::Text(value)) => Some(value),
            _ => None,
        }
    }

    /// The column an attribute's key was written at. Only meaningful for an attribute that has an entry.
    pub fn column(&self, name: &str) -> usize {
        self.columns.get(name).copied().unwrap_or(0)
    }
}

/// Checks `raw` against `table`.
///
/// `line` and `column` are the tag's own position, where a missing required attribute is reported.
pub fn read(
    tag: &str,
    raw: &[RawAttribute],
    table: &[(&'static str, AttributeSpec)],
    line: usize,
    column: usize,
) -> Result<Attributes, MarkupError> {
    let mut values = HashMap::new();
    let mut columns = HashMap::new();
    // What was written, apart from what was kept: an empty text value is kept as nothing, and a
    // second one of the same name is still a second one.
    let mut seen: HashSet<&str> = HashSet::new();

    for attribute in raw {
        let Some((_, spec)) = table.iter().find(|(name, _)| *name == attribute.name) else {
            return Err(MarkupError::new(
                error::UNKNOWN_ATTRIBUTE,
                line,
                attribute.column,
                Some(attribute.name.clone()),
                format!("<{}> has no attribute '{}'", tag, attribute.name),
            ));
        };
        if !seen.insert(attribute.name.as_str()) {
            return Err(MarkupError::new(
                error::INVALID_ATTRIBUTE,
                line,
                attribute.column,
                Some(attribute.name.clone()),
                format!("<{}> sets '{}' twice", tag, attribute.name),
            ));
        }
        if let Some(value) = coerce(tag, attribute, spec, line)? {
            values.insert(attribute.name.clone(), value);
            columns.insert(attribute.name.clone(), attribute.column);
        }
    }

    for (name, spec) in table {
        if spec.required() && !values.contains_key(*name) {
            return Err(MarkupError::new(
                error::INVALID_ATTRIBUTE,
                line,
                column,
                Some((*name).to_string()),
                format!("<{}> requires {}", tag, name),
            ));
        }
    }

    Ok(Attributes { values, columns })
}

fn coerce(
    tag: &str,
    attribute: &RawAttribute,
    spec: &AttributeSpec,
    line: usize,
) -> Result<Option<AttributeValue>, MarkupError> {
    let value = attribute.value.as_str();

    match spec {
        AttributeSpec::Integer { min, max, .. } => {
            let expected = format!("a whole number from {} to {}", min, max);
            let digits = value.strip_prefix('-').unwrap_or(value);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(refuse(tag, attribute, line, &expected));
            }
            match value.parse::<i32>() {
                Ok(parsed) if parsed >= *min && parsed <= *max => {
                    Ok(Some(AttributeValue::Integer(parsed)))
                }
                _ => Err(refuse(tag, attribute, line, &expected)),
            }
        }
        AttributeSpec::Enum { values, .. } => {
            let wanted = value.to_lowercase();
            if let Some(candidate) = values.iter().find(|c| c.to_lowercase() == wanted) {
                return Ok(Some(AttributeValue::Text((*candidate).to_string())));
            }
            let (last, rest) = values.split_last().expect("an enum spec lists its values");
            let listed = rest.join(", ");
            Err(refuse(
                tag,
                attribute,
                line,
                &format!("{} or {}", listed, last),
            ))
        }
        AttributeSpec::Text { max_length, .. } => {
            if value.is_empty() {
                return Ok(None);
            }
            if utf16::len(value) > *max_length {
                return Err(refuse(
                    tag,
                    attribute,
                    line,
                    &format!("at most {} characters", max_length),
                ));
            }
            Ok(Some(AttributeValue::Text(value.to_string())))
        }
        AttributeSpec::Char { .. } => {
            if value.chars().count() != 1 {
                return Err(refuse(tag, attribute, line, "a single character"));
            }
            Ok(Some(AttributeValue::Text(value.to_string())))
        }
        AttributeSpec::Sides { min, max, .. } => {
            let expected = format!(
                "1 to 4 whole numbers from {} to {}, separated by commas",
                min, max
            );
            let values = read_sides(value, *min, *max)
                .ok_or_else(|| refuse(tag, attribute, line, &expected))?;
            let [top, right, bottom, left] = expand_sides(&values);
            Ok(Some(AttributeValue::Text(format!(
                "{top},{right},{bottom},{left}"
            ))))
        }
    }
}

/// One to four whole numbers within bounds, a comma between each and any spaces after it, or
/// nothing when the value is not that.
fn read_sides(value: &str, min: i32, max: i32) -> Option<Vec<i32>> {
    let parts: Vec<&str> = value.split(',').collect();
    if parts.len() > 4 {
        return None;
    }
    let mut values = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        // Spaces are allowed after a comma only, so never before the first number or after any.
        let number = if index == 0 {
            *part
        } else {
            part.trim_start_matches(' ')
        };
        let digits = number.strip_prefix('-').unwrap_or(number);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        match number.parse::<i32>() {
            Ok(parsed) if parsed >= min && parsed <= max => values.push(parsed),
            _ => return None,
        }
    }
    Some(values)
}

/// The four sides one to four values set, top, right, bottom and left, in the order CSS gives them.
pub fn expand_sides(values: &[i32]) -> [i32; 4] {
    let top = values[0];
    let right = values.get(1).copied().unwrap_or(top);
    let bottom = values.get(2).copied().unwrap_or(top);
    let left = values.get(3).copied().unwrap_or(right);
    [top, right, bottom, left]
}

fn refuse(tag: &str, attribute: &RawAttribute, line: usize, expected: &str) -> MarkupError {
    MarkupError::new(
        error::INVALID_ATTRIBUTE,
        line,
        attribute.column,
        Some(attribute.name.clone()),
        format!(
            "<{}> {}={} is not accepted; expected {}",
            tag, attribute.name, attribute.value, expected
        ),
    )
}
