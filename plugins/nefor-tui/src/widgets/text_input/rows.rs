//! An editable text of several lines, cut into the rows it takes on screen,
//! and where the cursor is among them.

use std::ops::Range;

use crate::frame::{char_width, text_width};
use crate::wrap::{char_rows, words};

/// A row on screen: the bytes of the draft it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedRow {
    pub start_byte: usize,
    pub end_byte: usize,
    /// The row ends at a line break of the draft, not where it wraps.
    pub terminated_by_newline: bool,
}

/// The rows `value` takes in a prompt `width` columns wide. There is always
/// one, for the cursor to stand in; so there is after a final line break.
pub fn wrap_value(value: &str, width: u16) -> Vec<WrappedRow> {
    let mut out = Vec::new();
    let mut start = 0;
    for line in value.split('\n') {
        let end = start + line.len();
        let rows = wrap_line(line, width.into());
        out.extend(rows.into_iter().map(|row| WrappedRow {
            start_byte: start + row.start,
            end_byte: start + row.end,
            terminated_by_newline: false,
        }));
        if let Some(last) = out.last_mut() {
            last.terminated_by_newline = end < value.len();
        }
        start = end + 1;
    }
    out
}

/// Unlike [`word_rows`], ends with a row for what is typed next, even when a
/// long word has just filled the one before.
fn wrap_line(line: &str, width: usize) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut col = 0;
    for (word, is_space) in words(line) {
        let taken = text_width(&line[word.clone()]);
        if col == 0 && taken > width {
            start = word.end;
            rows.extend(char_rows(line, word, width));
            continue;
        }
        if col + taken > width {
            rows.push(start..word.start);
            col = 0;
            if is_space {
                start = word.end;
                continue;
            }
            start = word.start;
        }
        col += taken;
    }
    rows.push(start..line.len());
    rows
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
        let col = text_width(slice);
        return (i, col);
    }
    // In a space that a row breaks at and no row shows: the end of the draft.
    let last = &rows[rows.len() - 1];
    let col = text_width(&value[last.start_byte..last.end_byte]);
    (rows.len() - 1, col)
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
        let w = char_width(ch);
        if col + w > target_col {
            return last_byte;
        }
        col += w;
        last_byte += ch.len_utf8();
    }
    row.end_byte
}

#[cfg(test)]
mod tests;
