//! An editable text: its draft with the cursor and the selection, and what an
//! edit does to them. All offsets are bytes into the draft.
//!
//! - [`keys`]: which key does which edit.
//! - [`rows`]: the rows a long draft wraps into.
//! - [`draw`]: how much of it is shown, and how it looks.

pub(crate) mod draw;
pub(crate) mod keys;
mod rows;

use std::collections::VecDeque;
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

/// How many edits can be undone.
const HISTORY: usize = 128;

#[derive(Debug, Default)]
pub(crate) struct TextInputState {
    draft: Draft,
    undo: VecDeque<Draft>,
    redo: VecDeque<Draft>,
    /// The first row and the first column that are shown. Only an input of a
    /// single line scrolls sideways; the others wrap.
    pub(crate) scroll_y: u16,
    scroll_x: u16,
    /// The width it was last drawn in. Before that, nothing wraps.
    width: u16,
    /// The wheel has moved away from the cursor, until the next key.
    looks_around: bool,
}

#[derive(Debug, Clone, Default)]
struct Draft {
    text: String,
    cursor: usize,
    /// The other end of the selection.
    anchor: Option<usize>,
}

impl Draft {
    fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        Some(anchor.min(self.cursor)..anchor.max(self.cursor))
    }

    fn before(&self) -> &str {
        &self.text[..self.cursor]
    }

    fn after(&self) -> &str {
        &self.text[self.cursor..]
    }

    fn previous_letter(&self) -> usize {
        let last = self.before().grapheme_indices(true).next_back();
        last.map_or(0, |(at, _)| at)
    }

    fn next_letter(&self) -> usize {
        self.cursor + self.after().graphemes(true).next().map_or(0, str::len)
    }

    fn line_start(&self) -> usize {
        self.before().rfind('\n').map_or(0, |at| at + 1)
    }

    fn line_end(&self) -> usize {
        let end = self.after().find('\n');
        end.map_or(self.text.len(), |at| self.cursor + at)
    }

    /// The start of the word before the cursor.
    fn word_start(&self) -> usize {
        let letters = self.before().grapheme_indices(true).rev();
        let word = letters.skip_while(|(_, letter)| !is_in_word(letter));
        let first = word.take_while(|(_, letter)| is_in_word(letter)).last();
        first.map_or(0, |(at, _)| at)
    }

    /// The end of the word after the cursor.
    fn word_end(&self) -> usize {
        let letters = self.after().grapheme_indices(true);
        let word = letters.skip_while(|(_, letter)| !is_in_word(letter));
        let last = word.take_while(|(_, letter)| is_in_word(letter)).last();
        last.map_or(self.text.len(), |(at, letter)| {
            self.cursor + at + letter.len()
        })
    }
}

fn is_in_word(letter: &str) -> bool {
    letter.starts_with(|ch: char| ch.is_alphanumeric() || ch == '_')
}

impl TextInputState {
    pub(crate) fn new(text: &str) -> Self {
        let mut state = Self {
            width: u16::MAX,
            ..Self::default()
        };
        state.set_text(text);
        state
    }

    pub(crate) fn text(&self) -> &str {
        &self.draft.text
    }

    /// Another draft from the config. The cursor goes to its end, where a
    /// person types on.
    pub(crate) fn set_text(&mut self, text: &str) {
        if self.draft.text != text {
            self.draft = Draft {
                text: text.to_owned(),
                cursor: text.len(),
                anchor: None,
            };
            self.looks_around = false;
        }
    }

    fn take_text(&mut self) -> String {
        self.undo.clear();
        self.redo.clear();
        std::mem::take(&mut self.draft).text
    }

    /// Replace a part of the draft. Returns whether that changes it, like all
    /// edits here.
    fn replace(&mut self, range: Range<usize>, text: &str) -> bool {
        if range.is_empty() && text.is_empty() {
            return false;
        }
        remember(&mut self.undo, self.draft.clone());
        self.redo.clear();
        self.draft.cursor = range.start + text.len();
        self.draft.anchor = None;
        self.draft.text.replace_range(range, text);
        true
    }

    fn insert(&mut self, text: &str) -> bool {
        let cursor = self.draft.cursor;
        let range = self.draft.selection().unwrap_or(cursor..cursor);
        self.replace(range, text)
    }

    /// Delete the selection, or else from the cursor to `to`.
    fn erase(&mut self, to: usize) -> bool {
        let selection = self.draft.selection();
        self.draft.anchor = None;
        match selection {
            Some(range) => self.replace(range, ""),
            None => self.delete_to(to),
        }
    }

    fn delete_to(&mut self, to: usize) -> bool {
        let cursor = self.draft.cursor;
        self.replace(cursor.min(to)..cursor.max(to), "")
    }

    fn undo(&mut self) -> bool {
        let Some(draft) = self.undo.pop_back() else {
            return false;
        };
        remember(&mut self.redo, std::mem::replace(&mut self.draft, draft));
        true
    }

    fn redo(&mut self) -> bool {
        let Some(draft) = self.redo.pop_back() else {
            return false;
        };
        remember(&mut self.undo, std::mem::replace(&mut self.draft, draft));
        true
    }

    fn move_to(&mut self, to: usize, selects: bool) {
        let anchor = self.draft.anchor.unwrap_or(self.draft.cursor);
        self.draft.anchor = selects.then_some(anchor);
        self.draft.cursor = to;
    }

    /// Move to the row above or below. Returns false if there is none.
    fn move_to_row(&mut self, below: bool, selects: bool) -> bool {
        let rows = rows::wrap(self.text(), self.width);
        let (row, col) = rows::place_of(self.text(), &rows, self.draft.cursor);
        let target = if below {
            row.checked_add(1)
        } else {
            row.checked_sub(1)
        };
        let Some(target) = target.and_then(|row| rows.get(row)) else {
            return false;
        };
        self.move_to(rows::offset_at(self.text(), target, col), selects);
        true
    }
}

fn remember(history: &mut VecDeque<Draft>, draft: Draft) {
    if history.len() == HISTORY {
        history.pop_front();
    }
    history.push_back(draft);
}
