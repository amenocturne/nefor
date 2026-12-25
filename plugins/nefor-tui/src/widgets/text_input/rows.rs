//! The rows a text takes in an input, and where the cursor is among them.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::frame::cells;
use crate::letters::{letter_indices, text_width};
use crate::style::Style;
use crate::wrap::word_rows;

/// The rows of `text` in `width` columns, as ranges of its bytes. There is always one, for the
/// cursor to stand in, also after a final line break. The last column stays free, for the
/// cursor behind a full row.
pub(super) fn wrap(text: &str, width: usize) -> Vec<Range<usize>> {
    let width = width.saturating_sub(1).max(1);
    let mut rows = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let end = start + line.len();
        let letters = letter_indices(line).map(|(at, _)| start + at);
        let places: Vec<_> = letters.chain([end]).collect();
        let cells: Vec<_> = cells(line, Style::default()).collect();
        for row in word_rows(&cells, width) {
            rows.push(places[row.start]..places[row.end]);
        }
        // After a space that no row shows, typing goes on in the next one.
        if line.is_empty() || rows.last().is_some_and(|row| row.end < end) {
            rows.push(end..end);
        }
        start = end + 1;
    }
    rows
}

/// The row and the column of a place in the text. Where a row wraps, that is the start of the
/// next one, because typing goes on there. The spaces a row wraps at count as columns behind
/// it.
pub(super) fn place_of(text: &str, rows: &[Range<usize>], at: usize) -> (usize, usize) {
    let row = rows.partition_point(|row| row.start <= at) - 1;
    (row, text_width(&text[rows[row].start..at]))
}

/// The place at a column of a row, or at its end if it is shorter.
pub(super) fn place_at(text: &str, row: &Range<usize>, col: usize) -> usize {
    let mut taken = 0;
    let mut letters = text[row.clone()].grapheme_indices(true);
    let beyond = letters.find(|(_, letter)| {
        taken += text_width(letter);
        taken > col
    });
    beyond.map_or(row.end, |(at, _)| row.start + at)
}
