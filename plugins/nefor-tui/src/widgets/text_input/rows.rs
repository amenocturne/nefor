//! The rows a draft takes on screen, and where the cursor is among them.

use std::ops::Range;

use crate::frame::{char_width, text_width};
use crate::wrap::{char_rows, words};

/// A row on screen: the bytes of the draft it shows.
pub(super) struct Row {
    pub(super) range: Range<usize>,
    /// It ends at a line break of the draft, not where it wraps.
    ends_line: bool,
}

/// The rows of `text` in a prompt of `width` columns. There is always one, for
/// the cursor to stand in, also after a final line break.
pub(super) fn wrap(text: &str, width: u16) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let ranges = wrap_line(line, width.into()).into_iter();
        rows.extend(ranges.map(|range| Row {
            range: start + range.start..start + range.end,
            ends_line: false,
        }));
        let end = start + line.len();
        if let Some(last) = rows.last_mut() {
            last.ends_line = end < text.len();
        }
        start = end + 1;
    }
    rows
}

/// Unlike [`crate::wrap::word_rows`], ends with a row for what is typed next,
/// even when a long word has just filled the one before.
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

/// The row and the column of an offset. Where a row wraps, that is the start
/// of the next one, because typing goes on there.
pub(super) fn place_of(text: &str, rows: &[Row], offset: usize) -> (usize, usize) {
    let found = rows.iter().enumerate().position(|(at, row)| {
        let next = rows.get(at + 1);
        let wraps_here = !row.ends_line && next.is_some_and(|next| next.range.start == offset);
        (row.range.start..=row.range.end).contains(&offset) && !wraps_here
    });
    // An offset in a space that no row shows, because a row wraps at it, is
    // taken for the end of the draft.
    let row = found.unwrap_or(rows.len() - 1);
    let Range { start, end } = rows[row].range;
    let end = found.map_or(end, |_| offset);
    (row, text_width(&text[start..end]))
}

/// The offset at a column of a row, or at its end if it is shorter.
pub(super) fn offset_at(text: &str, row: &Row, col: usize) -> usize {
    let mut taken = 0;
    let shown = &text[row.range.clone()];
    let beyond = shown.char_indices().find(|(_, ch)| {
        taken += char_width(*ch);
        taken > col
    });
    beyond.map_or(row.range.end, |(at, _)| row.range.start + at)
}
