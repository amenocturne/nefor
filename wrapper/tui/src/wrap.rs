//! Cutting text into rows of a limited width.

use std::borrow::Cow;
use std::ops::Range;

use serde::Deserialize;

use crate::frame::{width_of, Cell};

/// What happens to a line that is wider than its place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Wrap {
    /// It goes on in the next row, between words.
    #[default]
    Word,
    /// It goes on in the next row, between any two letters.
    Char,
    /// It is cut at its end.
    None,
    /// It is cut at its end, and `…` says so.
    Ellipsis,
    /// It is cut at its start.
    Tail,
    /// It is cut at its start, and `…` says so.
    TailEllipsis,
}

impl Wrap {
    pub(crate) fn goes_on(self) -> bool {
        matches!(self, Self::Word | Self::Char)
    }
}

type Row<'a> = Cow<'a, [Cell]>;

/// The rows of a text. One that goes on in more rows has none while it is empty.
pub(crate) fn rows(text: &[Cell], width: usize, wrap: Wrap) -> Vec<Row<'_>> {
    if width == 0 || text.is_empty() && wrap.goes_on() {
        return Vec::new();
    }
    let lines = text.split(|cell| cell.ch == '\n');
    lines
        .flat_map(|line| rows_of_line(line, width, wrap))
        .collect()
}

fn rows_of_line(line: &[Cell], width: usize, wrap: Wrap) -> Vec<Row<'_>> {
    let (Some(first), Some(last)) = (line.first(), line.last()) else {
        return vec![line.into()];
    };
    if !wrap.goes_on() && width_of(line) <= width {
        return vec![line.into()];
    }
    let ranges = match wrap {
        Wrap::Word => word_rows(line, width),
        Wrap::Char => letter_rows(line, 0..line.len(), width),
        Wrap::None => vec![head(line, width)],
        Wrap::Tail => vec![tail(line, width)],
        Wrap::Ellipsis => {
            let shown = &line[head(line, width - 1)];
            return vec![[shown, &[Cell::new('…', last.style)]].concat().into()];
        }
        Wrap::TailEllipsis => {
            let shown = &line[tail(line, width - 1)];
            return vec![[&[Cell::new('…', first.style)], shown].concat().into()];
        }
    };
    let rows = ranges.into_iter().map(|range| line[range].into());
    rows.collect()
}

fn head(line: &[Cell], width: usize) -> Range<usize> {
    0..count_fitting(line.iter(), width)
}

fn tail(line: &[Cell], width: usize) -> Range<usize> {
    line.len() - count_fitting(line.iter().rev(), width)..line.len()
}

fn count_fitting<'a>(letters: impl Iterator<Item = &'a Cell>, width: usize) -> usize {
    let mut taken = 0;
    let fitting = letters.take_while(|letter| {
        taken += letter.width();
        taken <= width
    });
    fitting.count()
}

/// Rows that break between words. The space a row breaks at is in no row, and a word wider
/// than a whole row is cut between its letters.
pub(crate) fn word_rows(line: &[Cell], width: usize) -> Vec<Range<usize>> {
    let is_space = |cell: &Cell| cell.ch.is_whitespace();
    let mut rows = Vec::new();
    // The row that is being filled, and the columns it takes so far.
    let (mut start, mut col) = (0, 0);
    let mut next = 0;
    for word in line.chunk_by(|a, b| is_space(a) == is_space(b)) {
        let at = next;
        next += word.len();
        let mut taken = width_of(word);
        if col > 0 && col + taken > width {
            rows.push(start..at);
            (start, col) = (at, 0);
            if is_space(&word[0]) {
                start = next;
                continue;
            }
        }
        if taken > width {
            rows.extend(letter_rows(line, start..next, width));
            // What comes next goes on behind the end of the word.
            if let Some(end) = rows.pop() {
                start = end.start;
                taken = width_of(&line[end]);
            }
        }
        col += taken;
    }
    if start < line.len() {
        rows.push(start..line.len());
    }
    rows
}

/// Rows that break between any two letters.
fn letter_rows(line: &[Cell], range: Range<usize>, width: usize) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let (mut start, mut col) = (range.start, 0);
    for at in range.clone() {
        let taken = line[at].width();
        if col + taken > width && at > start {
            rows.push(start..at);
            (start, col) = (at, 0);
        }
        col += taken;
    }
    rows.push(start..range.end);
    rows
}
