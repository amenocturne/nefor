//! The screen as rows of styled characters, and writing into them.

use std::ops::Range;
use std::sync::Arc;

use unicode_width::UnicodeWidthChar;

use crate::desc::{Span, Style};
use crate::layout::Size;

/// One character of a text to draw, or of a row of the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StyledChar {
    pub(crate) ch: char,
    pub(crate) style: Style,
    /// Where the Markdown link it belongs to points, as written there.
    pub(crate) link: Option<Arc<str>>,
}

impl StyledChar {
    pub(crate) fn new(ch: char, style: Style) -> Self {
        Self {
            ch,
            style,
            link: None,
        }
    }

    pub(crate) fn blank() -> Self {
        Self::new(' ', Style::default())
    }
}

pub(crate) fn styled(text: &str, style: Style) -> impl Iterator<Item = StyledChar> + '_ {
    text.chars().map(move |ch| StyledChar::new(ch, style))
}

/// The text of all spans in one run. A row may break anywhere in it, not only
/// between spans.
pub(crate) fn styled_spans(spans: &[Span]) -> Vec<StyledChar> {
    spans
        .iter()
        .flat_map(|span| styled(&span.text, span.style))
        .collect()
}

/// Columns a character takes: two for most emoji and East Asian characters,
/// none for a combining mark. One without columns is not sent to the terminal,
/// so neither is U+FE0F, which asks for the emoji form of `⚠`: behind it some
/// terminals move on by two columns and others by one, without it all by one.
pub(crate) fn char_width(ch: char) -> usize {
    ch.width().unwrap_or(0)
}

pub(crate) fn text_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

pub(crate) fn styled_width(text: &[StyledChar]) -> usize {
    text.iter().map(|styled| char_width(styled.ch)).sum()
}

/// The characters of a row of the screen, each with the columns it takes. The
/// blanks that fill up wide characters are left out.
pub(crate) fn characters(line: &[StyledChar]) -> impl Iterator<Item = (Range<usize>, &StyledChar)> {
    let mut next = 0;
    std::iter::from_fn(move || {
        let styled = line.get(next)?;
        let start = next;
        next += char_width(styled.ch).max(1);
        Some((start..next, styled))
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameBuffer {
    pub(crate) lines: Vec<Vec<StyledChar>>,
    /// The row that `lines` starts with. A buffer that holds only the visible
    /// part of a long widget drops what the widget draws above and below it.
    first_row: usize,
}

impl FrameBuffer {
    pub(crate) fn new(size: Size) -> Self {
        Self::part(size, 0)
    }

    pub(crate) fn part(size: Size, first_row: u16) -> Self {
        let line = vec![StyledChar::blank(); size.width.into()];
        Self {
            lines: vec![line; size.height.into()],
            first_row: first_row.into(),
        }
    }

    pub(crate) fn clear(&mut self) {
        for line in &mut self.lines {
            line.fill(StyledChar::blank());
        }
    }

    /// Rows a widget can draw into.
    pub(crate) fn rows(&self) -> Range<usize> {
        self.first_row..self.first_row + self.lines.len()
    }

    pub(crate) fn line_mut(&mut self, row: u16) -> Option<&mut Vec<StyledChar>> {
        let index = usize::from(row).checked_sub(self.first_row)?;
        self.lines.get_mut(index)
    }

    /// Write `text` into the columns `cols` of `row`, and return the column
    /// after it. What doesn't fit there is not drawn.
    pub(crate) fn write(
        &mut self,
        row: u16,
        cols: Range<u16>,
        text: impl IntoIterator<Item = StyledChar>,
    ) -> u16 {
        let mut col = usize::from(cols.start);
        let Some(line) = self.line_mut(row) else {
            return cols.start;
        };
        let end = line.len().min(cols.end.into());
        for styled in text {
            let width = char_width(styled.ch);
            if width == 0 {
                continue;
            }
            if col + width > end {
                break;
            }
            line[col] = styled;
            // The columns a wide character reaches into stay blank.
            line[col + 1..col + width].fill(StyledChar::blank());
            col += width;
        }
        col as u16
    }

    /// Like [`Self::write`], and the rest of `cols` becomes blank in `style`.
    pub(crate) fn write_filled(&mut self, row: u16, cols: Range<u16>, text: &str, style: Style) {
        let end = self.write(row, cols.clone(), styled(text, style));
        let blank = StyledChar::new(' ', style);
        self.write(row, end..cols.end, std::iter::repeat(blank));
    }
}
