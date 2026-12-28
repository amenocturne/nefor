//! A Markdown table, drawn once all its cells are known.

use crate::frame::{cells, width_of, Cell};
use crate::style::Style;
use crate::wrap::word_rows;

/// What was read of the table so far. The first row is the header.
#[derive(Default)]
pub(super) struct Table {
    rows: Vec<Vec<Vec<Cell>>>,
    row: Vec<Vec<Cell>>,
    /// The text of the cell that is being read.
    pub(super) cell: Vec<Cell>,
}

/// One long cell, such as a pasted address, must not decide how much space the other columns
/// get.
const MAX_COLUMN: usize = 200;

/// Narrower columns can't be read: every word would be cut.
const MIN_COLUMN: usize = 4;

impl Table {
    pub(super) fn end_cell(&mut self) {
        self.row.push(std::mem::take(&mut self.cell));
    }

    /// `rest` is what was written behind the last column, mostly nothing. It is shown in that
    /// column: a `|` in a command begins another one, though none was meant.
    pub(super) fn end_row(&mut self, rest: &str) {
        if let (Some(cell), false) = (self.row.last_mut(), rest.is_empty()) {
            cell.extend(plain(&format!(" {rest}")));
        }
        self.rows.push(std::mem::take(&mut self.row));
    }

    /// The table as lines of text, no wider than `width` unless its columns are at their
    /// narrowest.
    pub(super) fn draw(&self, width: usize) -> Vec<Cell> {
        let columns = self.column_widths(width);
        let mut out = Vec::new();
        for (at, row) in self.rows.iter().enumerate() {
            draw_row(row, &columns, &mut out);
            if at == 0 && self.rows.len() > 1 {
                let dashes: Vec<String> = columns.iter().map(|w| "─".repeat(w + 2)).collect();
                out.extend(plain(&format!("├{}┤\n", dashes.join("┼"))));
            }
        }
        out
    }

    fn column_widths(&self, width: usize) -> Vec<usize> {
        let count = self.rows.first().map_or(0, Vec::len);
        let widest = |at: usize| {
            let cells = self.rows.iter().filter_map(|row| row.get(at));
            cells.map(|cell| width_of(cell)).max().unwrap_or(0)
        };
        let mut columns: Vec<usize> = (0..count)
            .map(|at| widest(at).clamp(1, MAX_COLUMN))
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
fn shrink(columns: &mut [usize], available: usize) {
    if available <= columns.len() * MIN_COLUMN {
        columns.fill(MIN_COLUMN);
        return;
    }
    // A column that would become too narrow stays at the minimum, and the others share what it
    // could not give.
    let mut left = available;
    let mut open: Vec<&mut usize> = columns.iter_mut().collect();
    loop {
        let wanted: usize = open.iter().map(|width| **width).sum();
        if wanted <= left {
            return;
        }
        let to_share = left;
        let before = open.len();
        open.retain_mut(|width| {
            let share = **width * to_share / wanted;
            **width = share.max(MIN_COLUMN);
            if share < MIN_COLUMN {
                left -= MIN_COLUMN;
            }
            share >= MIN_COLUMN
        });
        if open.len() == before {
            return;
        }
    }
}

/// A row is as high as its highest cell.
fn draw_row(row: &[Vec<Cell>], columns: &[usize], out: &mut Vec<Cell>) {
    let wrap = |(cell, &width): (&Vec<Cell>, &usize)| word_rows(cell, width);
    let wrapped: Vec<_> = row.iter().zip(columns).map(wrap).collect();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(0).max(1);
    for line in 0..height {
        out.extend(plain("│"));
        for ((cell, rows), &width) in row.iter().zip(&wrapped).zip(columns) {
            let text = &cell[rows.get(line).cloned().unwrap_or_default()];
            let pad = width.saturating_sub(width_of(text));
            out.extend(plain(" "));
            out.extend_from_slice(text);
            out.extend(plain(&" ".repeat(pad)));
            out.extend(plain(" │"));
        }
        out.extend(plain("\n"));
    }
}

fn plain(text: &str) -> impl Iterator<Item = Cell> + '_ {
    cells(text, Style::default())
}
