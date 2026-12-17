//! Splits a line so it fits the paper width.
//!
//! Wrapping works on individual UTF-16 code units rather than on the line's text, because a
//! character's cost in columns depends on the width multiplier of the span it belongs to.
//! Breaks are chosen greedily at the last space that still fits, and a word longer than the
//! whole width is broken hard.

use crate::markup::model::{Line, Span, SpanStyle};

const SPACE: u16 = b' ' as u16;

/// One UTF-16 code unit with everything needed to place and reassemble it.
#[derive(Clone, Copy)]
struct Cell {
    unit: u16,
    style: SpanStyle,
    source_column: usize,
}

impl Cell {
    fn cost(&self) -> usize {
        self.style.width_mult() as usize
    }

    fn is_space(&self) -> bool {
        self.unit == SPACE
    }
}

/// Wraps a line to the given width.
///
/// Directives attach to the final fragment only, because a cut repeated once per fragment would
/// sever the paper mid-receipt. A line with no text is returned unchanged. A width of zero is
/// treated as one, since the loop could otherwise never place a character.
pub fn wrap(line: Line, columns: u16) -> Vec<Line> {
    if line.spans.is_empty() {
        return vec![line];
    }
    let rows = lay_out(flatten(&line), columns.max(1) as usize);
    to_lines(rows, line)
}

/// Expands the line's spans into one cell per UTF-16 code unit, carrying style forward.
fn flatten(line: &Line) -> Vec<Cell> {
    let mut cells = Vec::new();
    for span in &line.spans {
        for (offset, unit) in span.text.encode_utf16().enumerate() {
            cells.push(Cell {
                unit,
                style: span.style,
                source_column: span.column_at(offset),
            });
        }
    }
    cells
}

fn width_of(cells: &[Cell]) -> usize {
    cells.iter().map(Cell::cost).sum()
}

/// Greedily assigns cells to rows.
///
/// The loop re-examines the current cell after a break instead of advancing, so the cell that
/// triggered the break lands on the new row and is not lost.
fn lay_out(cells: Vec<Cell>, columns: usize) -> Vec<Vec<Cell>> {
    let mut rows: Vec<Vec<Cell>> = Vec::new();
    let mut row: Vec<Cell> = Vec::new();
    let mut width = 0;
    let mut last_space: Option<usize> = None;

    let mut index = 0;
    while index < cells.len() {
        let cell = cells[index];

        // Whitespace left over from a break would indent the continuation.
        if row.is_empty() && !rows.is_empty() && cell.is_space() {
            index += 1;
            continue;
        }

        if cell.is_space() {
            if width + cell.cost() > columns {
                // The space is itself the break point, so it is consumed.
                rows.push(std::mem::take(&mut row));
                width = 0;
                last_space = None;
                index += 1;
                continue;
            }
            last_space = Some(row.len());
        } else if !row.is_empty() && width + cell.cost() > columns {
            match last_space {
                Some(space) => {
                    // Everything after the last space is an unfinished word: move it down.
                    let carried = row[space + 1..].to_vec();
                    row.truncate(space);
                    rows.push(std::mem::replace(&mut row, carried));
                    width = width_of(&row);
                }
                None => {
                    // A word wider than the paper: break it rather than overflow.
                    rows.push(std::mem::take(&mut row));
                    width = 0;
                }
            }
            last_space = None;
            continue;
        }

        row.push(cell);
        width += cell.cost();
        index += 1;
    }
    rows.push(row);

    trim(rows)
}

/// Removes trailing spaces from every row, then drops rows left empty at the end, keeping at
/// least one so a line of nothing but spaces still prints as one blank line.
fn trim(mut rows: Vec<Vec<Cell>>) -> Vec<Vec<Cell>> {
    for row in &mut rows {
        while row.last().is_some_and(Cell::is_space) {
            row.pop();
        }
    }
    while rows.len() > 1 && rows.last().is_some_and(Vec::is_empty) {
        rows.pop();
    }
    rows
}

fn to_lines(rows: Vec<Vec<Cell>>, source: Line) -> Vec<Line> {
    let count = rows.len();
    let mut lines = Vec::with_capacity(count);
    let mut directives = Some(source.directives);
    for (index, row) in rows.into_iter().enumerate() {
        let last = index + 1 == count;
        lines.push(Line {
            align: source.align,
            wrap: source.wrap,
            spans: to_spans(&row),
            fills: Vec::new(),
            directives: if last {
                directives.take().unwrap_or_default()
            } else {
                Vec::new()
            },
        });
    }
    lines
}

/// Rebuilds spans from a row, merging neighbouring cells that share a style.
///
/// A run is converted from UTF-16 with replacement, so a surrogate pair the walk cut in two
/// prints as replacement characters instead of failing.
fn to_spans(row: &[Cell]) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut text: Vec<u16> = Vec::new();
    let mut style: Option<SpanStyle> = None;
    let mut start_column = 1;

    for cell in row {
        if let Some(current) = style.filter(|current| *current != cell.style) {
            spans.push(Span {
                text: String::from_utf16_lossy(&text),
                style: current,
                source_column: start_column,
            });
            text.clear();
        }
        if text.is_empty() {
            style = Some(cell.style);
            start_column = cell.source_column;
        }
        text.push(cell.unit);
    }
    if let Some(current) = style.filter(|_| !text.is_empty()) {
        spans.push(Span {
            text: String::from_utf16_lossy(&text),
            style: current,
            source_column: start_column,
        });
    }
    spans
}
