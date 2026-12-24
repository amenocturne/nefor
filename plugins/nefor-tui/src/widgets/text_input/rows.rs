//! The rows a draft takes on screen, and where the cursor is among them.

use std::ops::Range;

use crate::frame::{char_width, text_width};
use crate::wrap::{char_rows, words};

/// The rows of `text` in a prompt of `width` columns, as ranges of its bytes.
/// There is always one, for the cursor to stand in, also after a final line
/// break. The last column stays free, for the cursor behind a full row.
pub(super) fn wrap(text: &str, width: u16) -> Vec<Range<usize>> {
    let width = usize::from(width).saturating_sub(1).max(1);
    let mut rows = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let end = start + line.len();
        let shown = wrap_line(line, width).into_iter();
        rows.extend(shown.map(|row| start + row.start..start + row.end));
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
/// of the next one, because typing goes on there. The spaces a row wraps at
/// count as columns behind it.
pub(super) fn place_of(text: &str, rows: &[Range<usize>], offset: usize) -> (usize, usize) {
    let row = rows.partition_point(|row| row.start <= offset) - 1;
    (row, text_width(&text[rows[row].start..offset]))
}

/// The offset at a column of a row, or at its end if it is shorter.
pub(super) fn offset_at(text: &str, row: &Range<usize>, col: usize) -> usize {
    let mut taken = 0;
    let beyond = text[row.clone()].char_indices().find(|(_, ch)| {
        taken += char_width(*ch);
        taken > col
    });
    beyond.map_or(row.end, |(at, _)| row.start + at)
}
