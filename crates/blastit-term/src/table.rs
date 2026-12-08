//! Aligned two-column lists (`cli-ux.md` §4.3): the rows of a help page, its examples,
//! and any list whose left column names something. Each column is as wide as its widest
//! cell. A cell wider than its column is shortened by the column's [`Shrink`] (R7), and
//! the last column wraps under its own first line with a hanging indent. Widths are
//! display widths, so a wide character takes two columns.

use crate::caps::Caps;
use crate::measure;
use crate::sgr;
use crate::text::{Role, Text};

/// The blank columns before the first column.
const INDENT: usize = 2;

/// The blank columns between two columns.
const GAP: usize = 3;

/// The narrowest text column that is left when the other columns are shortened.
const MIN_TEXT: usize = 32;

/// Where a cell sits in its column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    /// Against the column's left edge.
    #[default]
    Left,
    /// Against the column's right edge.
    Right,
}

/// What happens to a cell wider than its column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shrink {
    /// Shown whole: the column widens to fit it. URLs, commands and statuses.
    #[default]
    Never,
    /// Cut at the end, and marked with an ellipsis.
    End,
    /// Cut in the middle, and marked with an ellipsis, so the start and the end stay.
    Middle,
}

/// One column of a [`Table`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column {
    /// Where the cells sit.
    pub align: Align,
    /// What happens to a cell wider than the column.
    pub shrink: Shrink,
    /// The role that colours the cells' text.
    pub role: Role,
}

impl Column {
    /// A left-aligned column that never shortens its cells.
    pub fn new(role: Role) -> Self {
        Self {
            align: Align::Left,
            shrink: Shrink::Never,
            role,
        }
    }

    /// The column, shortening its cells by `shrink`.
    #[must_use]
    pub fn shrinking(self, shrink: Shrink) -> Self {
        Self { shrink, ..self }
    }

    /// The column, with its cells aligned by `align`.
    #[must_use]
    pub fn aligned(self, align: Align) -> Self {
        Self { align, ..self }
    }
}

/// Rows of cells under one set of columns. Every cell is escaped and collapsed when it
/// is added (R18). The last column wraps; a cell beyond the table's columns is not shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    columns: Vec<Column>,
    rows: Vec<Vec<Text>>,
}

impl Table {
    /// An empty table with `columns`.
    pub fn new(columns: Vec<Column>) -> Self {
        Self {
            columns,
            rows: Vec::new(),
        }
    }

    /// Adds a row of cells, one per column. A missing cell is blank.
    pub fn row(&mut self, cells: &[&str]) {
        self.rows
            .push(cells.iter().map(|cell| Text::new(cell)).collect());
    }

    /// Whether the table has no rows.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The rows for `caps`, each line ending in a newline. A line is at most the
    /// stream's text width, unless a `Shrink::Never` cell is wider than the room left.
    pub fn render(&self, caps: Caps) -> String {
        let widths = self.fixed_widths(caps.text_width());
        let mut out = String::new();
        for row in &self.rows {
            out.push_str(&self.row_text(row, &widths, caps));
        }
        out
    }

    /// The widths of every column but the last: its widest cell, shortened to the room
    /// the table leaves a shrinking column.
    fn fixed_widths(&self, width: usize) -> Vec<usize> {
        let fixed = self.columns.len().saturating_sub(1);
        let budget = width.saturating_sub(INDENT + GAP * fixed);
        let cap = budget.saturating_sub(MIN_TEXT).max(budget / 2);
        self.columns
            .iter()
            .take(fixed)
            .enumerate()
            .map(|(index, column)| {
                let widest = self
                    .rows
                    .iter()
                    .map(|row| measure::width(cell(row, index)))
                    .max()
                    .unwrap_or(0);
                match column.shrink {
                    Shrink::Never => widest,
                    Shrink::End | Shrink::Middle => widest.min(cap),
                }
            })
            .collect()
    }

    /// One row as its lines: the fixed cells on the first line, and the last cell wrapped
    /// under them, each later line indented to the last column.
    fn row_text(&self, row: &[Text], widths: &[usize], caps: Caps) -> String {
        let head_width = INDENT + widths.iter().map(|width| width + GAP).sum::<usize>();
        let mut head = " ".repeat(INDENT);
        for ((index, column), width) in self.columns.iter().enumerate().zip(widths) {
            let shown = shorten(
                cell(row, index),
                *width,
                column.shrink,
                caps.glyphs.ellipsis(),
            );
            let padding = " ".repeat(width.saturating_sub(measure::width(&shown)));
            if column.align == Align::Right {
                head.push_str(&padding);
            }
            sgr::paint(&mut head, column.role, caps.colour, &shown);
            if column.align == Align::Left {
                head.push_str(&padding);
            }
            head.push_str(&" ".repeat(GAP));
        }
        let Some(last) = self.columns.last() else {
            return String::new();
        };
        let budget = caps.text_width().saturating_sub(head_width).max(1);
        let continuation = " ".repeat(head_width);
        let text = cell(row, self.columns.len().saturating_sub(1));
        let mut out = String::new();
        for (line_index, line) in measure::wrap(text, budget, budget).iter().enumerate() {
            let lead = if line_index == 0 {
                &head
            } else {
                &continuation
            };
            let mut line_text = lead.clone();
            sgr::paint(&mut line_text, last.role, caps.colour, line);
            out.push_str(line_text.trim_end_matches(' '));
            out.push('\n');
        }
        out
    }
}

/// The text of cell `index` of `row`, or the empty text when the row has no such cell.
fn cell(row: &[Text], index: usize) -> &str {
    row.get(index).map_or("", Text::as_str)
}

/// `text` shortened to `width` columns by `shrink`. `Never` returns it whole.
fn shorten(text: &str, width: usize, shrink: Shrink, ellipsis: &str) -> String {
    match shrink {
        Shrink::Never => text.to_string(),
        Shrink::End => measure::truncate_end(text, width, ellipsis),
        Shrink::Middle => measure::truncate_middle(text, width, ellipsis),
    }
}
