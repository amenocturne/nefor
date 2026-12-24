//! `tui.text_input` per-instance state + editing-key handlers.
//!
//! Browser-style controlled-component model: Lua holds the value source
//! of truth; the engine maintains the cursor, selection, scroll offset,
//! and undo stack across re-renders. The reconciler
//! preserves this state by matching `(type_tag, key)`; here we expose the
//! editing operations the input router invokes when a focused text_input
//! receives an editing key.
//!
//! All offsets are byte offsets into the UTF-8 value. Helpers below clamp
//! to the nearest character boundary so external callers never have to
//! reason about it.
//!
//! ## Soft-wrap (multi-line inputs)
//!
//! When `max_lines > 1` the layout pass word-wraps the value to the
//! viewport width and counts each soft-wrapped row toward the visible
//! line count. Cursor navigation (Up/Down arrows, Home/End) operates on
//! visual rows, not logical rows. Each wrapped row carries the byte
//! range `[start, end)` it covers in the original value so the cursor
//! can translate between byte offset and `(visual_row, visual_col)`.
//!
//! Single-line inputs (`max_lines == 1`) keep horizontal-scroll
//! behaviour: the value never wraps, but `scroll_x` is bumped so the
//! cursor stays inside the viewport.

use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar;

/// Maximum entries kept in the undo / redo history. The cap exists so a
/// runaway typing session doesn't grow unbounded; 128 covers normal
/// human-pace editing comfortably.
const HISTORY_CAP: usize = 128;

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
fn is_word_char(c: char) -> bool {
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

/// Display width of a single char, in cells (zero for combiners).
fn char_cell_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

/// One soft-wrapped row inside [`wrap_value`]'s output. Carries enough
/// context for cursor mapping in either direction:
///
/// - `start_byte` / `end_byte` — half-open byte range into the original
///   value covered by this row.
/// - `width` — visible cell width of the row (post-wrap).
/// - `terminated_by_newline` — `true` when this row ends at a hard `\n`
///   in the source value. Used so the cursor can sit on the empty row
///   after a trailing newline without "jumping" onto the previous row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedRow {
    pub start_byte: usize,
    pub end_byte: usize,
    pub width: usize,
    pub terminated_by_newline: bool,
}

/// Word-wrap `value` to the given viewport width, returning one
/// [`WrappedRow`] per visible row. Hard newlines always start a new row;
/// long logical lines are word-wrapped (with `wrap_char` fallback for
/// individual words longer than the viewport, mirroring [`crate::layout::wrap_text`]).
///
/// Width is measured in unicode display columns. A `width = 0` viewport
/// returns one empty row covering the whole value (the caller's clamp
/// handles the visual no-op).
pub fn wrap_value(value: &str, width: u16) -> Vec<WrappedRow> {
    if width == 0 {
        return vec![WrappedRow {
            start_byte: 0,
            end_byte: value.len(),
            width: 0,
            terminated_by_newline: false,
        }];
    }
    let limit = width as usize;
    let mut out: Vec<WrappedRow> = Vec::new();
    let bytes = value.as_bytes();
    let mut logical_start = 0usize;
    let mut i = 0usize;
    // Walk the value one logical line at a time (split by `\n`); after
    // each split, soft-wrap the contained slice.
    while i <= bytes.len() {
        let at_eof = i == bytes.len();
        let at_newline = !at_eof && bytes[i] == b'\n';
        if at_eof || at_newline {
            let line = &value[logical_start..i];
            wrap_logical_line(line, logical_start, limit, at_newline, &mut out);
            if at_newline {
                logical_start = i + 1;
                i += 1;
                if logical_start == bytes.len() {
                    // Trailing newline: emit an empty row anchored at the
                    // very end so the cursor can sit there.
                    out.push(WrappedRow {
                        start_byte: bytes.len(),
                        end_byte: bytes.len(),
                        width: 0,
                        terminated_by_newline: false,
                    });
                    break;
                }
            } else {
                break;
            }
        } else {
            // Skip multi-byte char lead bytes by stepping char-by-char
            // when we would land mid-char. The slice operations above
            // handle correctness; we just need to advance.
            let ch_len = char_byte_len(value, i);
            i += ch_len.max(1);
        }
    }
    if out.is_empty() {
        out.push(WrappedRow {
            start_byte: 0,
            end_byte: 0,
            width: 0,
            terminated_by_newline: false,
        });
    }
    out
}

fn char_byte_len(s: &str, idx: usize) -> usize {
    s[idx..].chars().next().map(|c| c.len_utf8()).unwrap_or(1)
}

/// Word-wrap a single `\n`-free slice to `limit` cells. Each emitted
/// row's byte offsets are anchored at `slice_origin` (the slice's start
/// in the parent value).
fn wrap_logical_line(
    line: &str,
    slice_origin: usize,
    limit: usize,
    terminator_is_newline: bool,
    out: &mut Vec<WrappedRow>,
) {
    if line.is_empty() {
        out.push(WrappedRow {
            start_byte: slice_origin,
            end_byte: slice_origin,
            width: 0,
            terminated_by_newline: terminator_is_newline,
        });
        return;
    }
    let runs = split_keeping_spaces(line);
    let mut row_start_in_line = 0usize;
    let mut cursor = 0usize; // byte offset within `line`
    let mut col = 0usize;
    for run in runs {
        let run_w: usize = run.chars().map(char_cell_width).sum();
        let run_bytes = run.len();
        if col == 0 && run_w > limit {
            // Word longer than the viewport — emit any in-flight row,
            // then char-wrap this run.
            char_wrap_run(run, slice_origin + cursor, limit, out);
            cursor += run_bytes;
            row_start_in_line = cursor;
            col = 0;
            continue;
        }
        if col + run_w > limit {
            // Close the current row at `cursor` and start a new one.
            out.push(WrappedRow {
                start_byte: slice_origin + row_start_in_line,
                end_byte: slice_origin + cursor,
                width: col,
                terminated_by_newline: false,
            });
            // If this run is pure whitespace, swallow it at the line
            // start (mirrors [`crate::layout::wrap_word`]).
            if run.chars().all(char::is_whitespace) {
                cursor += run_bytes;
                row_start_in_line = cursor;
                col = 0;
                continue;
            }
            row_start_in_line = cursor;
            col = 0;
        }
        cursor += run_bytes;
        col += run_w;
    }
    // Trailing partial row.
    out.push(WrappedRow {
        start_byte: slice_origin + row_start_in_line,
        end_byte: slice_origin + cursor,
        width: col,
        terminated_by_newline: terminator_is_newline,
    });
}

/// Char-wrap a single run that's wider than `limit`. Emits as many rows
/// as needed; each row's `terminated_by_newline` is `false` (the parent
/// caller decides what comes after).
fn char_wrap_run(run: &str, slice_origin: usize, limit: usize, out: &mut Vec<WrappedRow>) {
    let mut start = 0usize;
    let mut byte = 0usize;
    let mut col = 0usize;
    for ch in run.chars() {
        let w = char_cell_width(ch);
        if w > limit {
            // Single grapheme wider than the line — emit prior, then this on its own.
            if byte > start {
                out.push(WrappedRow {
                    start_byte: slice_origin + start,
                    end_byte: slice_origin + byte,
                    width: col,
                    terminated_by_newline: false,
                });
            }
            let next = byte + ch.len_utf8();
            out.push(WrappedRow {
                start_byte: slice_origin + byte,
                end_byte: slice_origin + next,
                width: w,
                terminated_by_newline: false,
            });
            byte = next;
            start = next;
            col = 0;
            continue;
        }
        if col + w > limit {
            out.push(WrappedRow {
                start_byte: slice_origin + start,
                end_byte: slice_origin + byte,
                width: col,
                terminated_by_newline: false,
            });
            start = byte;
            col = 0;
        }
        byte += ch.len_utf8();
        col += w;
    }
    if byte > start {
        out.push(WrappedRow {
            start_byte: slice_origin + start,
            end_byte: slice_origin + byte,
            width: col,
            terminated_by_newline: false,
        });
    }
}

/// Split `s` into runs that alternate whitespace and non-whitespace.
/// Mirrors [`crate::layout::split_keeping_spaces`] but lives here so this
/// module is self-contained.
fn split_keeping_spaces(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    if s.is_empty() {
        return out;
    }
    let mut start = 0usize;
    let mut in_space = s.starts_with(char::is_whitespace);
    let mut i = 0usize;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        let cw = c.is_whitespace();
        if cw != in_space {
            out.push(&s[start..i]);
            start = i;
            in_space = cw;
        }
        i += c.len_utf8();
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Soft-wrapped visible line count for a multi-line input — number of
/// rows produced by [`wrap_value`] at the given viewport width.
pub fn soft_wrapped_line_count(value: &str, width: u16) -> usize {
    wrap_value(value, width).len()
}

/// Map a byte offset to `(visual_row, visual_col)` within the soft-
/// wrapped layout. The cursor maps to the *first* row whose byte range
/// covers it — when the cursor sits exactly on a wrap boundary (i.e.
/// `cursor == row.end_byte` for some non-final row that didn't end on a
/// hard `\n`), it visually belongs at the next row's start so typing
/// flows on.
pub fn cursor_in_wrap_for(value: &str, rows: &[WrappedRow], cursor: usize) -> (usize, usize) {
    if rows.is_empty() {
        return (0, 0);
    }
    for (i, row) in rows.iter().enumerate() {
        let in_row = cursor >= row.start_byte && cursor <= row.end_byte;
        if !in_row {
            continue;
        }
        let next_starts_here = rows
            .get(i + 1)
            .is_some_and(|n| n.start_byte == cursor && cursor == row.end_byte);
        if next_starts_here && !row.terminated_by_newline {
            continue;
        }
        let local_end = cursor.min(value.len());
        let local_start = row.start_byte.min(local_end);
        let slice = &value[local_start..local_end];
        let col: usize = slice.chars().map(char_cell_width).sum();
        return (i, col);
    }
    let last = match rows.last() {
        Some(r) => r,
        None => {
            tracing::warn!("cursor_in_wrap_for: empty rows, returning (0, 0)");
            return (0, 0);
        }
    };
    (rows.len() - 1, last.width)
}

/// Inverse of [`cursor_in_wrap_for`] — translate `(visual_row,
/// target_col)` into a byte offset, clamped to the row's content. Used
/// by Up/Down arrow when the cursor needs to land on a different visual
/// row at approximately the same column.
pub fn byte_offset_for_visual(
    value: &str,
    rows: &[WrappedRow],
    visual_row: usize,
    target_col: usize,
) -> usize {
    let row = match rows.get(visual_row) {
        Some(r) => r,
        None => return rows.last().map(|r| r.end_byte).unwrap_or(value.len()),
    };
    if target_col == 0 {
        return row.start_byte;
    }
    let slice = &value[row.start_byte..row.end_byte];
    let mut col = 0usize;
    let mut last_byte = row.start_byte;
    for ch in slice.chars() {
        let w = char_cell_width(ch);
        if col + w > target_col {
            return last_byte;
        }
        col += w;
        last_byte += ch.len_utf8();
    }
    row.end_byte
}

// ── Editing operations ────────────────────────────────────────────────────
//
// Only content changes return a new value for the change callback.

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

// Hard-newline navigation retains its byte-column policy, but a shorter or
// differently encoded line may put that column inside a scalar.
fn floor_char_boundary(value: &str, mut offset: usize) -> usize {
    while !value.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[cfg(test)]
mod tests;
