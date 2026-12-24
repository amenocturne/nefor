//! A Markdown table, drawn once all its cells are known.

use crate::desc::Style;
use crate::frame::{char_width, styled, StyledChar};
use crate::wrap::word_rows;

type Cell = Vec<StyledChar>;

/// The cells as the parser delivers them. The first row is the header.
#[derive(Default)]
pub(super) struct Table {
    rows: Vec<Vec<Cell>>,
    row: Vec<Cell>,
    /// The cell whose text is being read.
    pub(super) cell: Option<Cell>,
}

/// One long cell, such as a pasted address, must not decide how much space the
/// other columns get.
const MAX_COLUMN: usize = 200;

/// Narrower columns can't be read: every word would be cut.
const MIN_COLUMN: usize = 4;

impl Table {
    pub(super) fn start_cell(&mut self) {
        self.cell = Some(Cell::new());
    }

    pub(super) fn end_cell(&mut self) {
        self.row.extend(self.cell.take());
    }

    pub(super) fn end_row(&mut self) {
        self.rows.push(std::mem::take(&mut self.row));
    }

    /// The table as lines of text, no wider than `width` unless its columns
    /// are at their narrowest.
    pub(super) fn draw(&self, width: usize) -> Vec<StyledChar> {
        let columns = self.column_widths(width);
        let mut out = Vec::new();
        for (at, row) in self.rows.iter().enumerate() {
            let cells: Vec<Vec<&[StyledChar]>> = row
                .iter()
                .zip(&columns)
                .map(|(cell, &width)| wrap_cell(cell, width))
                .collect();
            let height = cells.iter().map(Vec::len).max().unwrap_or(0).max(1);
            for line in 0..height {
                out.extend(plain("│"));
                for (cell, &width) in cells.iter().zip(&columns) {
                    let text = cell.get(line).copied().unwrap_or_default();
                    let pad = width.saturating_sub(visual_width(text));
                    out.extend(plain(" "));
                    out.extend_from_slice(text);
                    out.extend(std::iter::repeat_n(StyledChar::blank(), pad));
                    out.extend(plain(" │"));
                }
                out.extend(plain("\n"));
            }
            if at == 0 && self.rows.len() > 1 {
                let dashes: Vec<String> = columns.iter().map(|w| "─".repeat(w + 2)).collect();
                let line = format!("├{}┤\n", dashes.join("┼"));
                out.extend(plain(&line));
            }
        }
        out
    }

    fn column_widths(&self, width: usize) -> Vec<usize> {
        let count = self.rows.first().map_or(0, Vec::len);
        let mut columns: Vec<usize> = (0..count)
            .map(|at| {
                let cells = self.rows.iter().filter_map(|row| row.get(at));
                let widest = cells.map(|cell| visual_width(cell)).max();
                widest.unwrap_or(0).clamp(1, MAX_COLUMN)
            })
            .collect();
        // Each column has a space on both sides and a border after it.
        let borders = 1 + 3 * count;
        if borders + columns.iter().sum::<usize>() > width {
            shrink(&mut columns, width.saturating_sub(borders));
        }
        columns
    }
}

/// Take the missing space from every column in proportion to its width.
fn shrink(columns: &mut [usize], budget: usize) {
    if budget <= columns.len() * MIN_COLUMN {
        columns.fill(MIN_COLUMN);
        return;
    }
    // A column that reaches the minimum stays there, and the others share
    // what it could not give.
    let mut done = vec![false; columns.len()];
    loop {
        let (mut wanted, mut left) = (0, budget);
        for (width, done) in columns.iter().zip(&done) {
            if *done {
                left = left.saturating_sub(*width);
            } else {
                wanted += width;
            }
        }
        if wanted <= left {
            return;
        }
        let before = done.clone();
        for (width, done) in columns.iter_mut().zip(&mut done) {
            if !*done {
                let share = *width * left / wanted;
                *done = share < MIN_COLUMN;
                *width = share.max(MIN_COLUMN);
            }
        }
        if done == before {
            return;
        }
    }
}

fn plain(text: &str) -> impl Iterator<Item = StyledChar> + '_ {
    styled(text, Style::default())
}

fn wrap_cell(cell: &[StyledChar], width: usize) -> Vec<&[StyledChar]> {
    let rows = word_rows(cell, width, |word| visual_width(&cell[word]));
    rows.into_iter().map(|row| &cell[row]).collect()
}

/// Columns a terminal gives to `text`. A character that takes one column takes
/// two when U+FE0F after it asks for its emoji form, as in `⚠️`.
fn visual_width(text: &[StyledChar]) -> usize {
    let mut total = 0;
    let mut last = 0;
    for styled in text {
        let width = match styled.ch {
            '\u{FE0F}' if last == 1 => 1,
            ch => char_width(ch),
        };
        total += width;
        last = if styled.ch == '\u{FE0F}' {
            last + width
        } else {
            width
        };
    }
    total
}
