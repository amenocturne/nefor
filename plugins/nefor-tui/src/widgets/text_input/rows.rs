//! The rows a draft takes on screen, and where the cursor is among them.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::letters::text_width;
use crate::wrap::word_rows;

/// The rows of `text` in a prompt of `width` columns, as ranges of its bytes.
/// There is always one, for the cursor to stand in, also after a final line
/// break. The last column stays free, for the cursor behind a full row.
pub(super) fn wrap(text: &str, width: u16) -> Vec<Range<usize>> {
    let width = usize::from(width).saturating_sub(1).max(1);
    let mut rows = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let end = start + line.len();
        let shown = word_rows(line, width, |word| text_width(&line[word]));
        let next = shown.last().map_or(0, |row| row.end);
        rows.extend((shown.into_iter()).map(|row| start + row.start..start + row.end));
        // After a space that no row shows, typing goes on in the next one.
        if line.is_empty() || next < line.len() {
            rows.push(end..end);
        }
        start = end + 1;
    }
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
    let beyond = text[row.clone()]
        .grapheme_indices(true)
        .find(|(_, letter)| {
            taken += text_width(letter);
            taken > col
        });
    beyond.map_or(row.end, |(at, _)| row.start + at)
}
