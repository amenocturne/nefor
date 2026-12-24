//! An editable text of several lines, cut into the rows it takes on screen,
//! and where the cursor is among them.

use unicode_width::UnicodeWidthChar;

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

pub(crate) fn char_byte_len(s: &str, idx: usize) -> usize {
    s[idx..].chars().next().map(|c| c.len_utf8()).unwrap_or(1)
}

/// Word-wrap a single `\n`-free slice to `limit` cells. Each emitted
/// row's byte offsets are anchored at `slice_origin` (the slice's start
/// in the parent value).
pub(crate) fn wrap_logical_line(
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
pub(crate) fn char_wrap_run(
    run: &str,
    slice_origin: usize,
    limit: usize,
    out: &mut Vec<WrappedRow>,
) {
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
pub(crate) fn split_keeping_spaces(s: &str) -> Vec<&str> {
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

/// Display width of a single char, in cells (zero for combiners).
pub(crate) fn char_cell_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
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

#[cfg(test)]
mod tests;
