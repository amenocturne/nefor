//! An editable text: its draft, its cursor and selection, and what an edit
//! does to them. All offsets are bytes into the draft.
//!
//! - [`keys`]: which key does which edit.
//! - [`rows`]: the rows a long draft wraps into.
//! - [`draw`]: how it looks.

pub mod draw;
pub mod keys;
pub mod rows;

use std::collections::VecDeque;

use rows::{byte_offset_for_visual, cursor_in_wrap_for, wrap_value};

/// Maximum entries kept in the undo / redo history. The cap exists so a
/// runaway typing session doesn't grow unbounded; 128 covers normal
/// human-pace editing comfortably.
pub(crate) const HISTORY_CAP: usize = 128;

/// Per-instance editing state for a `text_input`. Lives inside
/// `InstanceState::TextInput(_)` so the reconciler preserves it across
/// rebuilds keyed on `(type_tag, key)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextInputState {
    /// The native draft, independent of the current view description.
    pub last_value: String,
    /// Cursor position in bytes within `last_value`.
    pub cursor: usize,
    /// Anchored end of the selection. `None` = no selection. Selection
    /// spans `[min(anchor, cursor), max(anchor, cursor))`.
    pub selection_anchor: Option<usize>,
    /// Horizontal scroll in cells. Increments when the cursor moves
    /// past the rightmost visible column. Used by single-line inputs;
    /// multi-line inputs soft-wrap instead and never advance this.
    pub scroll_x: u16,
    /// Vertical scroll in lines. Increments past the bottom visible row.
    pub scroll_y: u16,
    /// Most-recent viewport width observed during layout (in cells).
    /// Cached so editing-key handlers (Up/Down, Home/End on a wrapped
    /// row, scroll bookkeeping) can reason about the visual layout
    /// without re-deriving it each call. Zero until the first paint —
    /// fall back to whole-line semantics until the layout pass runs.
    pub viewport_width: u16,
    /// Undo stack — most recent edit at the back.
    pub undo: VecDeque<Snapshot>,
    /// Redo stack — most recent undone edit at the back.
    pub redo: VecDeque<Snapshot>,
    /// User is mouse-wheeling through the buffer; suspends the
    /// cursor-pin in [`crate::layout::sync_multi_line_scroll_y`] so the
    /// wheel can peek at parts of the buffer outside the cursor's row.
    /// Cleared by any cursor-moving key, any content mutation, and the
    /// natural value-shrink path (`replace_value` rewriting `last_value`
    /// — submit clears the buffer, so scroll_y collapses to 0 and the
    /// flag must clear too). Mirrors `ScrollableState::was_at_end` in
    /// purpose: a one-bit user-intent latch that the auto-pin checks
    /// before stealing the viewport back.
    pub manual_scroll: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub value: String,
    pub cursor: usize,
    pub selection_anchor: Option<usize>,
}

impl TextInputState {
    /// Replacements move the caret to the end; the old selection no longer maps.
    pub fn replace_value(&mut self, value: &str) {
        if self.last_value == value {
            return;
        }
        self.last_value = value.to_owned();
        self.cursor = value.len();
        self.selection_anchor = None;
        self.manual_scroll = false;
        self.scroll_y = self
            .scroll_y
            .min(u16::try_from(value.split('\n').count() - 1).unwrap_or(u16::MAX));
    }

    pub fn clear_after_submit(&mut self) {
        self.replace_value("");
        self.undo.clear();
        self.redo.clear();
    }

    /// Produce a snapshot of the current value+cursor for the undo
    /// stack. Caller pushes via [`Self::push_undo`] before mutating.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            value: self.last_value.clone(),
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
        }
    }

    /// Push the current state onto the undo stack and clear redo (any
    /// new edit invalidates the redo trail). Capped at [`HISTORY_CAP`].
    pub fn push_undo(&mut self) {
        if self.undo.len() == HISTORY_CAP {
            self.undo.pop_front();
        }
        self.undo.push_back(self.snapshot());
        self.redo.clear();
    }

    /// Apply a snapshot in place, replacing value+cursor+selection.
    pub fn restore(&mut self, snap: Snapshot) {
        self.last_value = snap.value;
        self.cursor = snap.cursor;
        self.selection_anchor = snap.selection_anchor;
    }

    /// Selection range as `[start, end)`. `None` if no selection.
    pub fn selection_range(&self) -> Option<(usize, usize)> {
        self.selection_anchor.map(|anchor| {
            let lo = anchor.min(self.cursor);
            let hi = anchor.max(self.cursor);
            (lo, hi)
        })
    }

    /// Clear the selection (cursor stays put).
    pub fn clear_selection(&mut self) {
        self.selection_anchor = None;
    }
}

impl TextInputState {
    /// Insert a single char at the cursor. Replaces the active selection
    /// if any.
    pub fn insert_char(&mut self, ch: char) -> Option<String> {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        self.insert_str(s)
    }

    /// Insert a UTF-8 string at the cursor (or in place of the active
    /// selection).
    pub fn insert_str(&mut self, s: &str) -> Option<String> {
        if s.is_empty() {
            return None;
        }
        self.push_undo();
        let mut value = self.last_value.clone();
        let (lo, hi) = match self.selection_range() {
            Some(r) => r,
            None => (self.cursor, self.cursor),
        };
        value.replace_range(lo..hi, s);
        self.cursor = lo + s.len();
        self.selection_anchor = None;
        self.last_value = value.clone();
        Some(value)
    }

    /// Backspace: delete selection if any, else the char before cursor.
    pub fn backspace(&mut self) -> Option<String> {
        if self.selection_range().is_some() {
            return self.delete_selection();
        }
        if self.cursor == 0 {
            return None;
        }
        self.push_undo();
        let prev = prev_char_boundary(&self.last_value, self.cursor);
        let mut value = self.last_value.clone();
        value.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.last_value = value.clone();
        Some(value)
    }

    /// Delete: drop selection if any, else the char after cursor.
    pub fn delete_forward(&mut self) -> Option<String> {
        if self.selection_range().is_some() {
            return self.delete_selection();
        }
        if self.cursor >= self.last_value.len() {
            return None;
        }
        self.push_undo();
        let next = next_char_boundary(&self.last_value, self.cursor);
        let mut value = self.last_value.clone();
        value.replace_range(self.cursor..next, "");
        self.last_value = value.clone();
        Some(value)
    }

    /// Replace the selection with the empty string. No-op when there is
    /// no selection.
    pub fn delete_selection(&mut self) -> Option<String> {
        let (lo, hi) = self.selection_range()?;
        if lo == hi {
            self.selection_anchor = None;
            return None;
        }
        self.push_undo();
        let mut value = self.last_value.clone();
        value.replace_range(lo..hi, "");
        self.cursor = lo;
        self.selection_anchor = None;
        self.last_value = value.clone();
        Some(value)
    }

    /// Move cursor one char left. With `extend_selection`, anchors the
    /// selection on first call and grows it.
    pub fn move_left(&mut self, extend_selection: bool) -> Option<String> {
        self.update_selection_anchor(extend_selection);
        self.cursor = prev_char_boundary(&self.last_value, self.cursor);
        if !extend_selection {
            self.selection_anchor = None;
        }
        None
    }

    pub fn move_right(&mut self, extend_selection: bool) -> Option<String> {
        self.update_selection_anchor(extend_selection);
        self.cursor = next_char_boundary(&self.last_value, self.cursor);
        if !extend_selection {
            self.selection_anchor = None;
        }
        None
    }

    pub fn move_to_line_start(&mut self, extend_selection: bool) -> Option<String> {
        self.update_selection_anchor(extend_selection);
        self.cursor = line_start(&self.last_value, self.cursor);
        if !extend_selection {
            self.selection_anchor = None;
        }
        None
    }

    pub fn move_to_line_end(&mut self, extend_selection: bool) -> Option<String> {
        self.update_selection_anchor(extend_selection);
        self.cursor = line_end(&self.last_value, self.cursor);
        if !extend_selection {
            self.selection_anchor = None;
        }
        None
    }

    /// Move cursor to the previous visual row, preserving column when
    /// possible. No-op on the first row. Uses soft-wrap layout when the
    /// viewport width is known (multi-line input post-layout); else
    /// falls back to hard-newline rows.
    pub fn move_up(&mut self, extend_selection: bool) -> Option<String> {
        self.update_selection_anchor(extend_selection);
        if self.viewport_width > 0 {
            let value = self.last_value.clone();
            let rows = wrap_value(&value, self.viewport_width);
            let (visual_row, col) = cursor_in_wrap_for(&value, &rows, self.cursor);
            if visual_row == 0 {
                return None;
            }
            self.cursor = byte_offset_for_visual(&value, &rows, visual_row - 1, col);
        } else {
            // Hard-newline fallback (also handles single-line case
            // gracefully — cursor sits at start of value, no-op).
            let cur_line_start = line_start(&self.last_value, self.cursor);
            if cur_line_start == 0 {
                return None;
            }
            let col = self.cursor - cur_line_start;
            let prev_line_end = cur_line_start - 1;
            let prev_line_start = line_start(&self.last_value, prev_line_end);
            let prev_line_len = prev_line_end - prev_line_start;
            self.cursor =
                floor_char_boundary(&self.last_value, prev_line_start + col.min(prev_line_len));
        }
        if !extend_selection {
            self.selection_anchor = None;
        }
        None
    }

    pub fn move_down(&mut self, extend_selection: bool) -> Option<String> {
        self.update_selection_anchor(extend_selection);
        if self.viewport_width > 0 {
            let value = self.last_value.clone();
            let rows = wrap_value(&value, self.viewport_width);
            let (visual_row, col) = cursor_in_wrap_for(&value, &rows, self.cursor);
            if visual_row + 1 >= rows.len() {
                return None;
            }
            self.cursor = byte_offset_for_visual(&value, &rows, visual_row + 1, col);
        } else {
            let cur_line_start = line_start(&self.last_value, self.cursor);
            let cur_line_end = line_end(&self.last_value, self.cursor);
            if cur_line_end == self.last_value.len() {
                return None;
            }
            let col = self.cursor - cur_line_start;
            let next_line_start = cur_line_end + 1;
            let next_line_end = line_end(&self.last_value, next_line_start);
            let next_line_len = next_line_end - next_line_start;
            self.cursor =
                floor_char_boundary(&self.last_value, next_line_start + col.min(next_line_len));
        }
        if !extend_selection {
            self.selection_anchor = None;
        }
        None
    }

    pub fn select_all(&mut self) -> Option<String> {
        if self.last_value.is_empty() {
            return None;
        }
        self.selection_anchor = Some(0);
        self.cursor = self.last_value.len();
        None
    }

    /// Ctrl+U: delete from cursor to start of current logical line.
    /// No-op when cursor already at line start.
    pub fn delete_to_line_start(&mut self) -> Option<String> {
        let start = line_start(&self.last_value, self.cursor);
        if start == self.cursor {
            return None;
        }
        self.push_undo();
        let mut value = self.last_value.clone();
        value.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.selection_anchor = None;
        self.last_value = value.clone();
        Some(value)
    }

    /// Ctrl+K: delete from cursor to end of current logical line. The
    /// trailing `\n` (if any) survives so the line break stays intact.
    /// No-op when cursor already at line end.
    pub fn delete_to_line_end(&mut self) -> Option<String> {
        let end = line_end(&self.last_value, self.cursor);
        if end == self.cursor {
            return None;
        }
        self.push_undo();
        let mut value = self.last_value.clone();
        value.replace_range(self.cursor..end, "");
        self.selection_anchor = None;
        self.last_value = value.clone();
        Some(value)
    }

    /// Ctrl+W / Alt+Backspace: delete word backward — skip whitespace
    /// then alphanumeric+underscore run before the cursor. Mirrors
    /// readline semantics.
    pub fn delete_word_backward(&mut self) -> Option<String> {
        let target = word_boundary_left(&self.last_value, self.cursor);
        if target == self.cursor {
            return None;
        }
        self.push_undo();
        let mut value = self.last_value.clone();
        value.replace_range(target..self.cursor, "");
        self.cursor = target;
        self.selection_anchor = None;
        self.last_value = value.clone();
        Some(value)
    }

    /// Alt+Delete: delete word forward — skip whitespace then word run
    /// after the cursor.
    pub fn delete_word_forward(&mut self) -> Option<String> {
        let target = word_boundary_right(&self.last_value, self.cursor);
        if target == self.cursor {
            return None;
        }
        self.push_undo();
        let mut value = self.last_value.clone();
        value.replace_range(self.cursor..target, "");
        self.selection_anchor = None;
        self.last_value = value.clone();
        Some(value)
    }

    /// Alt+Left: move cursor one word backward. Selection-extend-aware.
    pub fn move_word_left(&mut self, extend_selection: bool) -> Option<String> {
        self.update_selection_anchor(extend_selection);
        self.cursor = word_boundary_left(&self.last_value, self.cursor);
        if !extend_selection {
            self.selection_anchor = None;
        }
        None
    }

    /// Alt+Right: move cursor one word forward.
    pub fn move_word_right(&mut self, extend_selection: bool) -> Option<String> {
        self.update_selection_anchor(extend_selection);
        self.cursor = word_boundary_right(&self.last_value, self.cursor);
        if !extend_selection {
            self.selection_anchor = None;
        }
        None
    }

    /// Pop the most recent undo snapshot and apply it, pushing the
    /// current state onto the redo stack.
    pub fn undo(&mut self) -> Option<String> {
        let snap = self.undo.pop_back()?;
        let cur = self.snapshot();
        if self.redo.len() == HISTORY_CAP {
            self.redo.pop_front();
        }
        self.redo.push_back(cur);
        self.restore(snap);
        Some(self.last_value.clone())
    }

    pub fn redo(&mut self) -> Option<String> {
        let snap = self.redo.pop_back()?;
        let cur = self.snapshot();
        if self.undo.len() == HISTORY_CAP {
            self.undo.pop_front();
        }
        self.undo.push_back(cur);
        self.restore(snap);
        Some(self.last_value.clone())
    }

    /// Anchor the selection on the current cursor when `extend` is true
    /// and there is no anchor yet.
    fn update_selection_anchor(&mut self, extend: bool) {
        if extend && self.selection_anchor.is_none() {
            self.selection_anchor = Some(self.cursor);
        }
    }
}

/// Step left by one char from `idx`. Returns `idx` itself when already
/// at zero.
pub fn prev_char_boundary(s: &str, idx: usize) -> usize {
    if idx == 0 {
        return 0;
    }
    let mut i = idx.saturating_sub(1);
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Step right by one char from `idx`. Returns `s.len()` when already at
/// the end.
pub fn next_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut i = idx + 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Find the start of the line containing `idx` (offset of the byte right
/// after the previous `\n`, or `0`).
pub fn line_start(s: &str, idx: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = idx.min(s.len());
    while i > 0 && bytes[i - 1] != b'\n' {
        i -= 1;
    }
    i
}

/// Find the end of the line containing `idx` (offset of the next `\n`,
/// or `s.len()`).
pub fn line_end(s: &str, idx: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = idx.min(s.len());
    while i < s.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

/// Whether `c` belongs to a "word" run for cursor / delete word
/// operations. Mirrors readline's default class: alphanumerics +
/// underscore. Anything else (whitespace, punctuation, symbols) is a
/// boundary.
pub(crate) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Find the offset of the next word boundary to the LEFT of `idx`.
/// Skips trailing whitespace/punctuation, then walks across one word
/// run. Returns `0` when the cursor is at the start. Used by Ctrl+W /
/// Alt+Backspace / Alt+Left.
pub fn word_boundary_left(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    // Step 1: skip non-word chars on the left side of the cursor.
    while i > 0 {
        let prev = prev_char_boundary(s, i);
        let c = s[prev..i].chars().next().unwrap_or(' ');
        if is_word_char(c) {
            break;
        }
        i = prev;
    }
    // Step 2: walk back across the contiguous word run.
    while i > 0 {
        let prev = prev_char_boundary(s, i);
        let c = s[prev..i].chars().next().unwrap_or(' ');
        if !is_word_char(c) {
            break;
        }
        i = prev;
    }
    i
}

/// Find the offset of the next word boundary to the RIGHT of `idx`.
/// Skips leading non-word chars, then walks across one word run.
pub fn word_boundary_right(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    // Step 1: skip non-word chars at the cursor.
    while i < s.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        if is_word_char(c) {
            break;
        }
        i = next_char_boundary(s, i);
    }
    // Step 2: walk forward across the word run.
    while i < s.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        if !is_word_char(c) {
            break;
        }
        i = next_char_boundary(s, i);
    }
    i
}

/// Whether the input should accept Shift+Enter newline insertion. Single-
/// line inputs (`max_lines = 1`) ignore Shift+Enter and bubble it.
pub fn allows_newline_insert(max_lines: u16) -> bool {
    max_lines > 1
}

// Hard-newline navigation retains its byte-column policy, but a shorter or
// differently encoded line may put that column inside a scalar.
pub(crate) fn floor_char_boundary(value: &str, mut offset: usize) -> usize {
    while !value.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[cfg(test)]
mod tests;
