//! Expands `<fill>` into the characters it stands for, once the paper's width is known.
//!
//! Alignment on a thermal printer justifies a whole line buffer, so a label-left, amount-right
//! row cannot be written with it. Such a row is padding, and padding needs a column count that
//! belongs to the device. This is the first stage that holds one.

use crate::markup::model::{Line, Span};

/// Replaces every fill on a line with the span it stands for.
///
/// `columns` is the device's printable columns at normal character width. The returned line has
/// no fills. A line that had none comes back unchanged.
pub fn resolve(line: Line, columns: u16) -> Line {
    if line.fills.is_empty() {
        return line;
    }

    let slack = (columns as usize).saturating_sub(line.columns());
    let budgets = share(slack, line.fills.len());
    let mut spans: Vec<Span> = Vec::with_capacity(line.spans.len() + line.fills.len());
    let mut next = 0;

    for (fill, budget) in line.fills.iter().zip(budgets) {
        // Fills are recorded in source order and never move backwards, so the untouched spans
        // before each one are a slice. The clamp keeps a malformed position from panicking.
        let end = fill.after_spans().min(line.spans.len()).max(next);
        spans.extend_from_slice(&line.spans[next..end]);
        next = end;

        // The budget is spent in whole characters, so a fill inside a width multiplier can
        // leave up to multiplier minus one columns unspent.
        let count = budget / fill.style().width_mult() as usize;
        if count > 0 {
            spans.push(Span {
                text: fill.character().repeat(count),
                style: fill.style(),
                source_column: fill.source_column(),
            });
        }
    }
    spans.extend_from_slice(&line.spans[next..]);

    Line {
        align: line.align,
        wrap: line.wrap,
        spans,
        fills: Vec::new(),
        directives: line.directives,
    }
}

/// Splits the slack between the fills that share it, the remainder going to the earliest gaps.
///
/// With more fills than columns the base is zero and the first `slack` fills take one column
/// each, so no special case is needed.
fn share(slack: usize, count: usize) -> Vec<usize> {
    let base = slack / count;
    let remainder = slack % count;
    (0..count)
        .map(|index| base + usize::from(index < remainder))
        .collect()
}
