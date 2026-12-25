//! What is typed, with the cursor and the selection. All places in it are bytes, and always
//! between two letters.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

/// How many edits can be undone. Each keeps a copy of the text.
const MAX_UNDO: usize = 128;

#[derive(Debug, Clone, Default)]
pub(crate) struct Draft {
    pub(crate) text: String,
    pub(crate) cursor: usize,
    /// The other end of the selection.
    anchor: Option<usize>,
}

impl Draft {
    /// With the cursor at the end.
    pub(super) fn typed(text: String) -> Self {
        Self {
            cursor: text.len(),
            text,
            anchor: None,
        }
    }

    pub(super) fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        Some(anchor.min(self.cursor)..anchor.max(self.cursor))
    }

    /// Move the cursor and select, or stop selecting.
    pub(super) fn move_to(&mut self, to: usize, selects: bool) {
        let anchor = self.anchor.unwrap_or(self.cursor);
        self.anchor = selects.then_some(anchor);
        self.cursor = to;
    }

    fn before(&self) -> &str {
        &self.text[..self.cursor]
    }

    fn after(&self) -> &str {
        &self.text[self.cursor..]
    }

    pub(super) fn previous_letter(&self) -> usize {
        let last = self.before().grapheme_indices(true).next_back();
        last.map_or(0, |(at, _)| at)
    }

    pub(super) fn next_letter(&self) -> usize {
        self.cursor + self.after().graphemes(true).next().map_or(0, str::len)
    }

    pub(super) fn line_start(&self) -> usize {
        self.before().rfind('\n').map_or(0, |at| at + 1)
    }

    pub(super) fn line_end(&self) -> usize {
        let end = self.after().find('\n');
        end.map_or(self.text.len(), |at| self.cursor + at)
    }

    /// The start of the word before the cursor.
    pub(super) fn word_start(&self) -> usize {
        let letters = self.before().grapheme_indices(true).rev();
        let word = letters.skip_while(|(_, letter)| !is_in_word(letter));
        let first = word.take_while(|(_, letter)| is_in_word(letter)).last();
        first.map_or(0, |(at, _)| at)
    }

    /// The end of the word after the cursor.
    pub(super) fn word_end(&self) -> usize {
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

/// The drafts before and after the current one.
#[derive(Debug, Default)]
pub(super) struct History {
    undo: Vec<Draft>,
    redo: Vec<Draft>,
}

// All of these return whether the text has changed.
impl History {
    pub(super) fn replace(&mut self, draft: &mut Draft, range: Range<usize>, text: &str) -> bool {
        if range.is_empty() && text.is_empty() {
            return false;
        }
        if self.undo.len() == MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo.push(draft.clone());
        self.redo.clear();
        draft.cursor = range.start + text.len();
        draft.anchor = None;
        draft.text.replace_range(range, text);
        true
    }

    pub(super) fn undo(&mut self, draft: &mut Draft) -> bool {
        step(&mut self.undo, &mut self.redo, draft)
    }

    pub(super) fn redo(&mut self, draft: &mut Draft) -> bool {
        step(&mut self.redo, &mut self.undo, draft)
    }
}

fn step(from: &mut Vec<Draft>, to: &mut Vec<Draft>, draft: &mut Draft) -> bool {
    let Some(next) = from.pop() else {
        return false;
    };
    to.push(std::mem::replace(draft, next));
    true
}
