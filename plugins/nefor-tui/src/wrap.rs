//! Cutting text into rows of a limited width.

use std::borrow::Cow;
use std::ops::Range;

use crate::desc::WrapMode;
use crate::frame::{Extra, StyledChar};
use crate::letters::letters;

/// A line to cut: plain text or styled letters.
pub(crate) trait Line {
    fn end(&self) -> usize;
    /// The first character of each letter in `range`, with its position.
    fn letters(&self, range: Range<usize>) -> impl Iterator<Item = (usize, char)>;
    /// The width of each letter in `range`, with its position.
    fn widths(&self, range: Range<usize>) -> impl Iterator<Item = (usize, usize)>;
}

impl Line for str {
    fn end(&self) -> usize {
        self.len()
    }

    fn letters(&self, range: Range<usize>) -> impl Iterator<Item = (usize, char)> {
        let start = range.start;
        letters(&self[range]).map(move |letter| (start + letter.at, letter.ch))
    }

    fn widths(&self, range: Range<usize>) -> impl Iterator<Item = (usize, usize)> {
        let start = range.start;
        letters(&self[range]).map(move |letter| (start + letter.at, letter.width()))
    }
}

impl Line for [StyledChar] {
    fn end(&self) -> usize {
        self.len()
    }

    fn letters(&self, range: Range<usize>) -> impl Iterator<Item = (usize, char)> {
        let letters = self[range.clone()].iter().map(|styled| styled.ch);
        range.zip(letters)
    }

    fn widths(&self, range: Range<usize>) -> impl Iterator<Item = (usize, usize)> {
        let widths = self[range.clone()].iter().map(StyledChar::width);
        range.zip(widths)
    }
}

/// Rows of plain text. One that wraps has none while it is empty, and a line
/// break at its end, as commands print it, doesn't begin another.
pub(crate) fn wrap_text(text: &str, width: u16, wrap: WrapMode) -> Vec<Cow<'_, str>> {
    if width == 0 {
        return Vec::new();
    }
    let text = match wrap {
        WrapMode::Word | WrapMode::Char if text.is_empty() => return Vec::new(),
        WrapMode::Word | WrapMode::Char => text.strip_suffix('\n').unwrap_or(text),
        _ => text,
    };
    let mut out = Vec::new();
    for line in text.split('\n') {
        if line.is_empty() {
            out.push(Cow::Borrowed(line));
            continue;
        }
        out.extend(rows(line, width.into(), wrap).into_iter().map(|row| {
            let text = &line[row.range];
            match row.cut {
                Cut::Nothing => Cow::Borrowed(text),
                Cut::Start => Cow::Owned(format!("…{text}")),
                Cut::End => Cow::Owned(format!("{text}…")),
            }
        }));
    }
    out
}

/// Rows of styled text.
pub(crate) fn wrap_styled(
    chars: &[StyledChar],
    width: u16,
    wrap: WrapMode,
) -> Vec<Cow<'_, [StyledChar]>> {
    if width == 0 || chars.is_empty() {
        return Vec::new();
    }
    let dots = |like: &StyledChar| {
        let link = like.link().cloned().map(Extra::link);
        StyledChar::new('…', like.style).linked(link.as_ref())
    };
    let mut out = Vec::new();
    for line in chars.split(|styled| styled.ch == '\n') {
        let (Some(first), Some(last)) = (line.first(), line.last()) else {
            out.push(Cow::Borrowed(line));
            continue;
        };
        out.extend(rows(line, width.into(), wrap).into_iter().map(|row| {
            let text = &line[row.range];
            match row.cut {
                Cut::Nothing => Cow::Borrowed(text),
                Cut::Start => Cow::Owned([&[dots(first)], text].concat()),
                Cut::End => Cow::Owned([text, &[dots(last)]].concat()),
            }
        }));
    }
    out
}

struct Row {
    range: Range<usize>,
    cut: Cut,
}

/// Where `…` stands for the characters a row leaves out.
enum Cut {
    Nothing,
    Start,
    End,
}

fn rows<L: Line + ?Sized>(line: &L, width: usize, wrap: WrapMode) -> Vec<Row> {
    let whole = 0..line.end();
    let (range, cut) = match wrap {
        WrapMode::Word => {
            let rows = word_rows(line, width, |word| width_of(line, word));
            return rows.into_iter().map(Row::plain).collect();
        }
        WrapMode::Char => {
            let rows = char_rows(line, whole, width);
            return rows.into_iter().map(Row::plain).collect();
        }
        WrapMode::Ellipsis | WrapMode::TailEllipsis if width_of(line, whole.clone()) <= width => {
            (whole, Cut::Nothing)
        }
        WrapMode::None => (head(line, width), Cut::Nothing),
        WrapMode::Ellipsis => (head(line, width - 1), Cut::End),
        WrapMode::Tail => (tail(line, width), Cut::Nothing),
        WrapMode::TailEllipsis => (tail(line, width - 1), Cut::Start),
    };
    vec![Row { range, cut }]
}

impl Row {
    fn plain(range: Range<usize>) -> Self {
        let cut = Cut::Nothing;
        Self { range, cut }
    }
}

fn width_of<L: Line + ?Sized>(line: &L, range: Range<usize>) -> usize {
    line.widths(range).map(|(_, width)| width).sum()
}

/// The beginning of a line, as much as fits.
fn head<L: Line + ?Sized>(line: &L, width: usize) -> Range<usize> {
    let mut taken = 0;
    let cut = line.widths(0..line.end()).find(|(_, letter)| {
        taken += letter;
        taken > width
    });
    0..cut.map_or(line.end(), |(at, _)| at)
}

/// The end of a line, as much as fits.
fn tail<L: Line + ?Sized>(line: &L, width: usize) -> Range<usize> {
    let mut left = width_of(line, 0..line.end());
    let first = line.widths(0..line.end()).find(|(_, letter)| {
        let fits = left <= width;
        left -= letter;
        fits
    });
    first.map_or(line.end(), |(at, _)| at)..line.end()
}

/// Rows that break between words. The space a row breaks at is in no row, and
/// a word wider than a whole row is cut between its letters.
pub(crate) fn word_rows<L: Line + ?Sized>(
    line: &L,
    width: usize,
    word_width: impl Fn(Range<usize>) -> usize,
) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut col = 0;
    for (word, is_space) in words(line) {
        let mut taken = word_width(word.clone());
        if col > 0 && col + taken > width {
            rows.push(start..word.start);
            col = 0;
            start = word.start;
            if is_space {
                start = word.end;
                continue;
            }
        }
        if taken > width {
            rows.extend(char_rows(line, word, width));
            // What comes next goes on behind the end of the word.
            if let Some(end) = rows.pop() {
                start = end.start;
                taken = word_width(end);
            }
        }
        col += taken;
    }
    if start < line.end() {
        rows.push(start..line.end());
    }
    rows
}

/// Rows that break between any two letters.
fn char_rows<L: Line + ?Sized>(line: &L, range: Range<usize>, width: usize) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let mut start = range.start;
    let mut col = 0;
    for (at, taken) in line.widths(range.clone()) {
        if col + taken > width && at > start {
            rows.push(start..at);
            start = at;
            col = 0;
        }
        col += taken;
    }
    if start < range.end {
        rows.push(start..range.end);
    }
    rows
}

/// The words of a line and the spaces between them, in order.
fn words<L: Line + ?Sized>(line: &L) -> Vec<(Range<usize>, bool)> {
    let mut words: Vec<(Range<usize>, bool)> = Vec::new();
    for (at, ch) in line.letters(0..line.end()) {
        let is_space = ch.is_whitespace();
        if let Some((word, was_space)) = words.last_mut() {
            if *was_space == is_space {
                continue;
            }
            word.end = at;
        }
        words.push((at..line.end(), is_space));
    }
    words
}
