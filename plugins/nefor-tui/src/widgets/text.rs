//! Text, wrapped or cut to the width there is, and rules made of one character.

use serde::Deserialize;

use crate::frame::{cells, width_of, Cell, Frame};
use crate::layout::{Limits, Rect, Size};
use crate::style::Style;
use crate::wrap::{rows, Wrap};

/// Text in one style. It fills its whole place, so that a background is a rectangle.
#[derive(Debug, Deserialize)]
pub(crate) struct Text {
    pub(crate) key: Option<String>,
    content: String,
    #[serde(default)]
    style: Style,
    #[serde(default)]
    wrap: Wrap,
    #[serde(skip)]
    sizes: KnownSizes,
}

impl Text {
    pub(crate) fn message(content: String) -> Self {
        Self {
            key: None,
            content,
            style: Style::default(),
            wrap: Wrap::Word,
            sizes: KnownSizes::default(),
        }
    }

    pub(crate) fn append(&mut self, text: &str) {
        self.content.push_str(text);
        self.sizes = KnownSizes::default();
    }

    /// Take over from the same text of the view before.
    pub(crate) fn go_on_as(&mut self, old: Self) {
        if self.content == old.content && self.wrap == old.wrap {
            self.sizes = old.sizes;
        }
    }

    fn cells(&self) -> Vec<Cell> {
        // A line break at the end, as commands print it, doesn't begin another row.
        let content = match self.content.strip_suffix('\n') {
            Some(content) if self.wrap.goes_on() => content,
            _ => &self.content,
        };
        cells(content, self.style).collect()
    }

    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        let size = self.sizes.get(limits);
        size.unwrap_or_else(|| {
            let size = size_of(&self.cells(), self.wrap, limits);
            self.sizes.add(limits, size)
        })
    }

    pub(crate) fn draw(&self, rect: Rect, out: &mut Frame) {
        draw(&self.cells(), self.wrap, self.style, rect, out);
    }
}

/// One text in several styles. It may wrap anywhere in it, not only where the style changes.
#[derive(Debug, Deserialize)]
pub(crate) struct Spans {
    spans: Vec<Span>,
    #[serde(default)]
    wrap: Wrap,
}

#[derive(Debug, Deserialize)]
struct Span {
    text: String,
    #[serde(flatten)]
    style: Style,
}

impl Spans {
    fn cells(&self) -> Vec<Cell> {
        let spans = self.spans.iter();
        spans
            .flat_map(|span| cells(&span.text, span.style))
            .collect()
    }

    pub(crate) fn lay_out(&self, limits: Limits) -> Size {
        size_of(&self.cells(), self.wrap, limits)
    }

    pub(crate) fn draw(&self, rect: Rect, out: &mut Frame) {
        draw(&self.cells(), self.wrap, Style::default(), rect, out);
    }
}

/// One character in every cell. In a row or column it is as long as the others are wide,
/// which makes rules and borders.
#[derive(Debug, Deserialize)]
pub(crate) struct Fill {
    char: String,
    #[serde(default)]
    style: Style,
}

impl Fill {
    pub(crate) fn draw(&self, rect: Rect, out: &mut Frame) {
        let cells: Vec<_> = cells(&self.char, self.style).collect();
        for row in rect.rows() {
            let cells = cells.iter().filter(|cell| cell.width() > 0);
            out.write(row, rect.cols(), cells.cycle().cloned());
        }
    }
}

/// The sizes a text had within its last two limits, because a list lays out its content
/// twice for every frame, with and without a scrollbar.
#[derive(Debug, Default)]
pub(crate) struct KnownSizes([Option<(Limits, Size)>; 2]);

impl KnownSizes {
    pub(crate) fn get(&self, limits: Limits) -> Option<Size> {
        let mut known = self.0.iter().flatten();
        known
            .find(|(known, _)| *known == limits)
            .map(|(_, size)| *size)
    }

    pub(crate) fn add(&mut self, limits: Limits, size: Size) -> Size {
        self.0 = [Some((limits, size)), self.0[0]];
        size
    }
}

pub(crate) fn size_of(text: &[Cell], wrap: Wrap, limits: Limits) -> Size {
    let rows = rows(text, limits.max.width, wrap);
    let width = rows.iter().map(|row| width_of(row)).max().unwrap_or(0);
    limits.nearest(Size {
        width,
        height: rows.len(),
    })
}

/// Draw `text`, and blanks in `style` in the rest of its place.
pub(crate) fn draw(text: &[Cell], wrap: Wrap, style: Style, rect: Rect, out: &mut Frame) {
    let mut rows = rows(text, rect.size.width, wrap).into_iter();
    for row in rect.rows() {
        let text = rows.next().unwrap_or_default();
        let end = out.write(row, rect.cols(), text.iter().cloned());
        if let Some(cells) = out.row_mut(row) {
            cells[end..rect.cols().end].fill(Cell::blank(style));
        }
    }
}
