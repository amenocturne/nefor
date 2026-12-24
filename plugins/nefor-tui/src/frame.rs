//! The screen as a grid of styled characters, and writing into it.

use unicode_width::UnicodeWidthChar;

use crate::desc::{Span, Style};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// One grapheme cluster's text. `" "` for blanks.
    pub text: String,
    pub style: Style,
    pub link: Option<crate::link::LinkTarget>,
}

impl Cell {
    pub fn blank() -> Self {
        Cell {
            text: " ".into(),
            style: Style::default(),
            link: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub cells: Vec<Cell>,
}

impl Line {
    fn blank(width: u16) -> Self {
        Line {
            cells: (0..width as usize).map(|_| Cell::blank()).collect(),
        }
    }

    fn reset(&mut self) {
        for c in &mut self.cells {
            *c = Cell::blank();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameBuffer {
    pub lines: Vec<Line>,
    /// Row offset for viewport-clipped scratch buffers. When non-zero,
    /// paint calls that target `row_idx` actually write to
    /// `lines[row_idx - row_offset]`. Rows below the offset are silently
    /// dropped (above the visible window). Default 0 for normal buffers.
    pub row_offset: usize,
}

impl FrameBuffer {
    pub fn new(width: u16, height: u16) -> Self {
        FrameBuffer {
            lines: (0..height as usize).map(|_| Line::blank(width)).collect(),
            row_offset: 0,
        }
    }

    pub fn with_offset(width: u16, height: u16, row_offset: usize) -> Self {
        FrameBuffer {
            lines: (0..height as usize).map(|_| Line::blank(width)).collect(),
            row_offset,
        }
    }

    /// Translate a content-space row index to a buffer-space index.
    /// Returns `None` if the row is outside the buffer window.
    #[inline]
    pub fn resolve_row(&self, row: usize) -> Option<usize> {
        if row < self.row_offset {
            return None;
        }
        let local = row - self.row_offset;
        if local < self.lines.len() {
            Some(local)
        } else {
            None
        }
    }

    pub(crate) fn reset(&mut self, width: u16, height: u16) {
        self.row_offset = 0;
        if self.lines.len() != height as usize
            || self.lines.first().map(|l| l.cells.len()).unwrap_or(0) != width as usize
        {
            *self = FrameBuffer::new(width, height);
            return;
        }
        for line in &mut self.lines {
            line.reset();
        }
    }
}

/// Word-wrap `content` to fit in `width` columns. Newlines in source are
/// hard breaks; returned vec elements never include a trailing newline.
/// One char paired with its style. The styled-text path (spans, and in
/// later 5b commits the markdown walker + animation frames) operates on
/// `Vec<StyledChar>` so wrapping decisions are independent of span
/// boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledChar {
    pub ch: char,
    pub style: Style,
    pub link: Option<crate::link::LinkTarget>,
}

/// Convert a plain string + style into styled chars.
pub(crate) fn styled_chars_from_str(s: &str, style: Style) -> Vec<StyledChar> {
    s.chars()
        .map(|ch| StyledChar {
            ch,
            style,
            link: None,
        })
        .collect()
}

/// Concatenate every span's chars into a single styled-char run.
/// Embedded `\n` becomes an explicit line break in `wrap_styled`.
pub fn styled_chars_from_spans(spans: &[Span]) -> Vec<StyledChar> {
    let mut out: Vec<StyledChar> = Vec::new();
    for span in spans {
        for ch in span.text.chars() {
            out.push(StyledChar {
                ch,
                style: span.style,
                link: None,
            });
        }
    }
    out
}

pub(crate) fn string_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

pub(crate) fn char_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

pub(crate) fn write_run(
    buf: &mut FrameBuffer,
    row: u16,
    col_start: u16,
    text: &str,
    style: &Style,
) {
    let Some(row_idx) = buf.resolve_row(row as usize) else {
        return;
    };
    let line = &mut buf.lines[row_idx];
    let mut col = col_start as usize;
    for ch in text.chars() {
        let w = char_width(ch);
        if w == 0 {
            continue;
        }
        if col >= line.cells.len() {
            break;
        }
        let mut s = String::new();
        s.push(ch);
        line.cells[col] = Cell {
            text: s,
            style: *style,
            link: None,
        };
        col += 1;
        // Wide chars (East-Asian Wide / Fullwidth / most emoji): the
        // glyph itself painted into one cell above; blank out the
        // remaining (w - 1) trailing cells so a previous frame's ink
        // doesn't bleed through, and so total advance equals the
        // glyph's display width. The earlier shape advanced `col += w`
        // before this loop AND advanced again per iteration, double-
        // counting wide chars: e.g. `你 好` rendered as `你  好` with
        // an extra blank between glyphs and every subsequent char
        // shifted right one cell per wide-char encountered (Bug 4 wide
        // chars).
        for _ in 1..w {
            if col >= line.cells.len() {
                break;
            }
            line.cells[col] = Cell::blank();
            col += 1;
        }
    }
}

/// Fill `[col, col + width)` on `row` with blank cells carrying `style`.
/// Used by leaf widgets (text, spans, markdown) to enforce the
/// "widget owns its rect" occlusion contract — trailing/leading cells
/// the glyphs don't touch still get the widget's style so a bg paints
/// as a solid rectangle.
pub(crate) fn blank_run(
    buf: &mut FrameBuffer,
    row: u16,
    col_start: u16,
    width: u16,
    style: &Style,
) {
    let Some(row_idx) = buf.resolve_row(row as usize) else {
        return;
    };
    let line = &mut buf.lines[row_idx];
    let start = col_start as usize;
    let end = start.saturating_add(width as usize).min(line.cells.len());
    for cell in &mut line.cells[start..end] {
        *cell = Cell {
            text: " ".to_string(),
            style: *style,
            link: None,
        };
    }
}

pub(crate) fn write_styled_row(
    buf: &mut FrameBuffer,
    row: u16,
    col_start: u16,
    max_width: u16,
    line: &[StyledChar],
) {
    let Some(row_idx) = buf.resolve_row(row as usize) else {
        return;
    };
    let line_buf = &mut buf.lines[row_idx];
    let limit = max_width as usize;
    let mut col = col_start as usize;
    let bound = (col_start as usize).saturating_add(limit);
    for sc in line {
        let w = char_width(sc.ch);
        if w == 0 {
            continue;
        }
        if col >= line_buf.cells.len() || col >= bound {
            break;
        }
        if col + w > bound {
            break;
        }
        let mut s = String::new();
        s.push(sc.ch);
        line_buf.cells[col] = Cell {
            text: s,
            style: sc.style,
            link: sc.link.clone(),
        };
        col += 1;
        // Wide-char spillover (East-Asian Wide / Fullwidth / most
        // emoji): blank the (w - 1) trailing cells so prior-frame ink
        // can't bleed through, AND so total advance equals the glyph's
        // display width. Earlier shape did `col += w` then advanced
        // again per blank, double-counting wide chars and visually
        // gapping CJK runs (Bug 4 wide chars). Mirrors the same fix in
        // `write_run` for plain-text painting.
        for _ in 1..w {
            if col >= line_buf.cells.len() || col >= bound {
                break;
            }
            line_buf.cells[col] = Cell::blank();
            col += 1;
        }
    }
}
