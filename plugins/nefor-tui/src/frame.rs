//! The screen as rows of styled letters, and writing into them.

use std::ops::Range;
use std::sync::Arc;

use crate::desc::{Span, Style};
use crate::layout::Size;
use crate::letters::{char_width, drawn, letter_width, letters, Letter, JOINER};

/// One letter of a text to draw, or of a row of the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StyledChar {
    pub(crate) ch: char,
    pub(crate) style: Style,
    /// Kept apart, so that the usual letter is small: a frame has thousands.
    extra: Option<Arc<Extra>>,
}

/// What only few letters have.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Extra {
    /// All characters of the letter, if there are more than the first.
    letter: Option<Box<str>>,
    /// Where the Markdown link it belongs to points, as written there.
    link: Option<Arc<str>>,
}

impl Extra {
    pub(crate) fn link(link: Arc<str>) -> Arc<Self> {
        Arc::new(Self {
            letter: None,
            link: Some(link),
        })
    }
}

impl StyledChar {
    pub(crate) fn new(ch: char, style: Style) -> Self {
        Self {
            ch,
            style,
            extra: None,
        }
    }

    pub(crate) fn blank() -> Self {
        Self::new(' ', Style::default())
    }

    pub(crate) fn letter(letter: &Letter<'_>, style: Style) -> Self {
        let extra = letter.whole.map(|whole| {
            Arc::new(Extra {
                letter: Some(whole.into()),
                link: None,
            })
        });
        Self {
            ch: letter.ch,
            style,
            extra,
        }
    }

    pub(crate) fn linked(self, link: Option<&Arc<Extra>>) -> Self {
        let Some(link) = link else {
            return self;
        };
        let extra = match &self.extra {
            None => link.clone(),
            Some(extra) => Arc::new(Extra {
                letter: extra.letter.clone(),
                link: link.link.clone(),
            }),
        };
        Self {
            extra: Some(extra),
            ..self
        }
    }

    pub(crate) fn link(&self) -> Option<&Arc<str>> {
        self.extra.as_ref()?.link.as_ref()
    }

    fn characters(&self) -> Option<&str> {
        self.extra.as_ref()?.letter.as_deref()
    }

    /// Columns it takes.
    pub(crate) fn width(&self) -> usize {
        self.characters()
            .map_or_else(|| char_width(self.ch), letter_width)
    }

    pub(crate) fn is_joined_to_next(&self) -> bool {
        self.characters()
            .is_some_and(|letter| letter.ends_with(JOINER))
    }

    /// Write what the terminal gets of it.
    pub(crate) fn draw(&self, out: &mut String) {
        match self.characters() {
            Some(letter) => out.extend(drawn(letter)),
            None => out.push(self.ch),
        }
    }

    /// Write it as it was in the text.
    pub(crate) fn copy(&self, out: &mut String) {
        match self.characters() {
            Some(letter) => out.push_str(letter),
            None => out.push(self.ch),
        }
    }
}

pub(crate) fn styled(text: &str, style: Style) -> impl Iterator<Item = StyledChar> + '_ {
    letters(text).map(move |letter| StyledChar::letter(&letter, style))
}

/// The text of all spans in one run. A row may break anywhere in it, not only
/// between spans.
pub(crate) fn styled_spans(spans: &[Span]) -> Vec<StyledChar> {
    spans
        .iter()
        .flat_map(|span| styled(&span.text, span.style))
        .collect()
}

pub(crate) fn styled_width(text: &[StyledChar]) -> usize {
    text.iter().map(StyledChar::width).sum()
}

/// The letters of a row of the screen, each with the columns it takes. The
/// blanks that fill up wide characters are left out.
pub(crate) fn letters_of(line: &[StyledChar]) -> impl Iterator<Item = (Range<usize>, &StyledChar)> {
    let mut next = 0;
    std::iter::from_fn(move || {
        let styled = line.get(next)?;
        let start = next;
        next += styled.width().max(1);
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
            let width = styled.width();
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
