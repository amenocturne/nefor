//! The screen as rows of cells: writing into them, and the bytes that bring the terminal up
//! to date.

use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use crate::layout::Size;
use crate::letters::{char_width, drawn, letter_width, letters, JOINER};
use crate::style::Style;

/// A letter to draw, or a place on the screen. There are thousands for each frame, and an
/// `Arc<String>` takes half the space of an `Arc<str>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cell {
    /// The letter, or the first character of it.
    pub(crate) ch: char,
    pub(crate) style: Style,
    /// The whole letter, if it has more than one character.
    letter: Option<Arc<String>>,
    /// Where the Markdown link it belongs to points, as written there.
    pub(crate) link: Option<Arc<String>>,
}

impl Cell {
    pub(crate) fn new(ch: char, style: Style) -> Self {
        Self {
            ch,
            style,
            letter: None,
            link: None,
        }
    }

    pub(crate) fn blank(style: Style) -> Self {
        Self::new(' ', style)
    }

    /// Columns it takes.
    #[inline]
    pub(crate) fn width(&self) -> usize {
        match &self.letter {
            Some(letter) => letter_width(letter),
            None => char_width(self.ch),
        }
    }

    pub(crate) fn is_joined_to_next(&self) -> bool {
        let letter = self.letter.as_ref();
        letter.is_some_and(|letter| letter.ends_with(JOINER))
    }

    /// Write what the terminal gets of it.
    pub(crate) fn draw(&self, out: &mut String) {
        match &self.letter {
            Some(letter) => out.extend(drawn(letter)),
            None => out.push(self.ch),
        }
    }

    /// Write it as it was in the text.
    pub(crate) fn copy(&self, out: &mut String) {
        match &self.letter {
            Some(letter) => out.push_str(letter),
            None => out.push(self.ch),
        }
    }
}

/// The letters of `text`. A line break is one of them.
pub(crate) fn cells(text: &str, style: Style) -> impl Iterator<Item = Cell> + '_ {
    letters(text).map(move |letter| {
        let mut chars = letter.chars();
        let first = chars.next().unwrap_or(' ');
        match letter {
            "\r\n" => Cell::new('\n', style),
            _ if chars.as_str().is_empty() => Cell::new(first, style),
            _ => Cell {
                letter: Some(Arc::new(letter.to_owned())),
                ..Cell::new(first, style)
            },
        }
    })
}

pub(crate) fn width_of(cells: &[Cell]) -> usize {
    cells.iter().map(Cell::width).sum()
}

/// The letters in a row of a frame, each with the columns it takes. The blanks that fill up
/// wide letters are left out.
pub(crate) fn letters_in(row: &[Cell]) -> impl Iterator<Item = (Range<usize>, &Cell)> {
    let mut next = 0;
    std::iter::from_fn(move || {
        let cell = row.get(next)?;
        let start = next;
        next += cell.width().max(1);
        Some((start..next, cell))
    })
}

#[derive(Debug)]
pub(crate) struct Frame {
    pub(crate) rows: Vec<Vec<Cell>>,
    window: Window,
}

/// The rows of a frame that can be drawn into. In a list they are some of its many, and what is
/// drawn above and below them is dropped.
#[derive(Debug, Clone, Copy)]
struct Window {
    /// Where it is in the frame.
    top: usize,
    height: usize,
    /// The number that its first row has for those who draw.
    first_row: usize,
}

impl Frame {
    pub(crate) fn new(size: Size) -> Self {
        Self::part(size, 0)
    }

    /// A frame for the rows from `first_row` on.
    pub(crate) fn part(size: Size, first_row: usize) -> Self {
        let row = vec![Cell::blank(Style::default()); size.width];
        Self {
            rows: vec![row; size.height],
            window: Window {
                top: 0,
                height: size.height,
                first_row,
            },
        }
    }

    /// Draw a list whose row `first_row` is the first in the place `rows`.
    pub(crate) fn scrolled(
        &mut self,
        rows: Range<usize>,
        first_row: usize,
        draw: impl FnOnce(&mut Self),
    ) {
        let window = self.window;
        let seen = self.row_numbers();
        let start = rows.start.max(seen.start);
        self.window = Window {
            top: window.top + (start - seen.start),
            height: rows.end.min(seen.end).saturating_sub(start),
            first_row: first_row + (start - rows.start),
        };
        draw(self);
        self.window = window;
    }

    /// The numbers of the rows that can be drawn into.
    pub(crate) fn row_numbers(&self) -> Range<usize> {
        self.window.first_row..self.window.first_row + self.window.height
    }

    pub(crate) fn row_mut(&mut self, row: usize) -> Option<&mut Vec<Cell>> {
        let below = row.checked_sub(self.window.first_row)?;
        let is_seen = below < self.window.height;
        is_seen.then(|| &mut self.rows[self.window.top + below])
    }

    /// Write `text` into the columns `cols` of `row`, and return the column after it. What
    /// doesn't fit there is not drawn.
    pub(crate) fn write(
        &mut self,
        row: usize,
        cols: Range<usize>,
        text: impl IntoIterator<Item = Cell>,
    ) -> usize {
        let Some(row) = self.row_mut(row) else {
            return cols.start;
        };
        let mut col = cols.start;
        let end = row.len().min(cols.end);
        for cell in text {
            let width = cell.width();
            if width == 0 {
                continue;
            }
            if col + width > end {
                break;
            }
            row[col] = cell;
            // The columns a wide letter reaches into stay blank.
            row[col + 1..col + width].fill(Cell::blank(Style::default()));
            col += width;
        }
        col
    }

    /// Write the bytes that make a terminal show this instead of `shown`. Without `shown` it is
    /// not known what is there.
    pub(crate) fn write_changes(&self, shown: Option<&Self>, out: &mut String) {
        let is_shown = |at: usize| shown.is_some_and(|shown| shown.rows[at] == self.rows[at]);
        let changed = (0..self.rows.len()).filter(|at| !is_shown(*at));
        let mut changed = changed.peekable();
        if shown.is_some() && changed.peek().is_none() {
            return;
        }
        // A terminal that knows the first and the last sequence shows all changes at once. The
        // cursor is hidden, because ours is drawn as a cell.
        out.push_str("\x1b[?2026h\x1b[?25l");
        if shown.is_none() {
            out.push_str("\x1b[2J");
        }
        for at in changed {
            // Go to the row, counted from one, and clear it.
            let _ = write!(out, "\x1b[{};1H\x1b[2K", at + 1);
            let mut style = None;
            for (_, cell) in letters_in(&self.rows[at]) {
                if style != Some(cell.style) {
                    cell.style.write(out);
                    style = Some(cell.style);
                }
                cell.draw(out);
            }
            out.push_str("\x1b[0m");
        }
        out.push_str("\x1b[?2026l");
    }
}
