//! An input a person types in. It grows with its text, and then scrolls.
//!
//! - [`draft`]: the text with the cursor and the selection, and what an edit does to it.
//! - [`keys`]: which key does which edit.
//! - [`rows`]: the rows a long text wraps into.

mod draft;
mod keys;
mod rows;

use std::path::PathBuf;

use serde::Deserialize;
use unicode_segmentation::UnicodeSegmentation;

use self::draft::{Draft, History};
use self::rows::{place_of, wrap};
use crate::frame::{cells, Cell, Frame};
use crate::layout::{Limits, Rect, Size};
use crate::letters::{letter_indices, text_width};
use crate::style::Style;

#[derive(Debug, Deserialize)]
pub(crate) struct TextInput {
    pub(crate) key: String,
    /// Whether keys go to it.
    pub(crate) focused: bool,
    /// How many rows it may take.
    max_lines: usize,
    /// The folder for images that are pasted from the clipboard. Each becomes a PNG file there,
    /// and its path is typed. Without the folder no image is pasted.
    pub(crate) pasted_images: Option<PathBuf>,
    /// Shown while nothing is typed.
    placeholder: Option<String>,
    #[serde(skip)]
    pub(crate) state: InputState,
}

/// What belongs to the terminal and stays from one view to the next.
#[derive(Debug, Default)]
pub(crate) struct InputState {
    pub(crate) draft: Draft,
    history: History,
    /// The width it was last laid out in.
    width: usize,
    first_row: usize,
    /// The wheel has moved away from the cursor, until the next key.
    looks_around: bool,
}

/// What a key or a paste did.
pub(crate) enum Edited {
    /// The key is not for a text input.
    Ignored,
    /// At most the cursor has moved.
    Nothing,
    /// The text is this now.
    Text(String),
    /// This was sent, and nothing is typed any more.
    Sent(String),
}

impl TextInput {
    pub(crate) fn text(&self) -> &str {
        &self.state.draft.text
    }

    /// Another text from the config. The cursor goes to its end, where a person types on.
    pub(crate) fn set_text(&mut self, text: String) {
        if self.text() != text {
            self.state.draft = Draft::typed(text);
            self.state.looks_around = false;
        }
    }

    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        let width = limits.max.width;
        let rows = wrap(self.text(), width);
        let height = rows.len().min(self.max_lines).max(1);
        let (row, _) = place_of(self.text(), &rows, self.state.draft.cursor);
        let state = &mut self.state;
        state.width = width;
        if !state.looks_around {
            // As little as needed to have the cursor in sight.
            state.first_row = state.first_row.clamp((row + 1).saturating_sub(height), row);
        }
        state.first_row = state.first_row.min(rows.len() - height);
        limits.nearest(Size { width, height })
    }

    /// Scroll to other rows than the one of the cursor.
    pub(crate) fn look_around(&mut self, by: isize) {
        let rows = wrap(self.text(), self.state.width).len();
        let last = rows - rows.min(self.max_lines);
        self.state.first_row = self.state.first_row.saturating_add_signed(by).min(last);
        self.state.looks_around = last > 0;
    }

    pub(crate) fn draw(&self, rect: Rect, out: &mut Frame) {
        let draft = &self.state.draft;
        let text = match &self.placeholder {
            Some(placeholder) if draft.text.is_empty() => placeholder,
            _ => &draft.text,
        };
        let selected = draft.selection().filter(|_| self.focused);
        let selected = selected.unwrap_or_default();
        let style_at = |at| Style {
            reverse: selected.contains(&at),
            ..Style::default()
        };

        let rows = wrap(text, rect.size.width);
        let next = rows.iter().skip(1).map(|row| row.start).chain([text.len()]);
        let shown = rows.iter().zip(next).skip(self.state.first_row);
        for (row, (shown, next)) in rect.rows().zip(shown) {
            let mut letters = Vec::new();
            for (at, letter) in letter_indices(&text[shown.clone()]) {
                letters.extend(cells(letter, style_at(shown.start + at)));
            }
            // Of the spaces and the line break behind a row, one blank is seen if any is
            // selected.
            let behind = selected.start.max(shown.end);
            if behind < selected.end.min(next) {
                letters.push(Cell::blank(style_at(behind)));
            }
            out.write(row, rect.cols(), letters);
        }
        // A selection looks like the cursor, which is at the end of it that moves.
        if self.focused && selected.is_empty() {
            let (row, col) = place_of(text, &rows, draft.cursor);
            let letter = text[draft.cursor..].graphemes(true).next();
            let width = letter.map_or(0, text_width).max(1);
            self.draw_cursor(row, col, width, rect, out);
        }
    }

    fn draw_cursor(&self, row: usize, col: usize, width: usize, rect: Rect, out: &mut Frame) {
        let Some(row) = row.checked_sub(self.state.first_row) else {
            return;
        };
        // Of the spaces a row wraps at, only the first may fit.
        let col = rect.col + col.min(rect.size.width - 1);
        if row < rect.size.height {
            let cells = out.row_mut(rect.row + row).into_iter().flatten();
            for cell in cells.take(rect.cols().end).skip(col).take(width) {
                cell.style.reverse = true;
            }
        }
    }
}
