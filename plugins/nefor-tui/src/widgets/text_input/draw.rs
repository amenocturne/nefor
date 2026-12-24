//! The size of a text input, the part of the draft it shows, and its looks.

use std::ops::Range;

use super::rows::{place_of, wrap};
use super::TextInputState;
use crate::desc::{Style, TextInputStyle};
use crate::frame::{char_width, styled, FrameBuffer};
use crate::input_protocol::ScrollPosition;
use crate::layout::{Constraints, Rect, Size};

/// How many rows an input may take, from its description.
#[derive(Clone, Copy)]
pub(crate) struct Lines {
    pub(crate) min: u16,
    pub(crate) max: u16,
}

impl Lines {
    /// The rows of a draft. An input of a single line doesn't wrap it.
    fn wrap(self, text: &str, width: u16) -> Vec<Range<usize>> {
        wrap(text, if self.max > 1 { width } else { u16::MAX })
    }

    fn shown(self, rows: &[Range<usize>]) -> u16 {
        let rows = rows.len().min(u16::MAX.into()) as u16;
        rows.max(self.min).min(self.max)
    }
}

pub(crate) fn layout_text_input(state: &mut TextInputState, lines: Lines, c: Constraints) -> Size {
    let width = c.max.width;
    let mut height = lines.min;
    if width > 0 {
        let rows = lines.wrap(state.text(), width);
        let (row, col) = place_of(state.text(), &rows, state.draft.cursor);
        height = lines.shown(&rows);
        let last = (rows.len() as u16).saturating_sub(height);
        state.width = width;
        state.scroll_x = match lines.max {
            1 => follow(state.scroll_x, col, width),
            _ => 0,
        };
        if !state.looks_around {
            state.scroll_y = follow(state.scroll_y, row, height);
        }
        state.scroll_y = state.scroll_y.min(last);
    }
    c.constrain(Size { width, height })
}

/// The first of `shown` rows or columns, moved as little as needed to have the
/// cursor among them.
fn follow(first: u16, cursor: usize, shown: u16) -> u16 {
    let cursor = cursor.min(usize::from(u16::MAX) - 1) as u16;
    first.min(cursor).max((cursor + 1).saturating_sub(shown))
}

/// Scroll to other rows than the one of the cursor, until the next key.
pub(crate) fn look_around(state: &mut TextInputState, lines: Lines, by: i32) -> ScrollPosition {
    let rows = lines.wrap(state.text(), state.width);
    let viewport_height = lines.shown(&rows);
    let scroll_y_max = (rows.len() as u16).saturating_sub(viewport_height);
    if scroll_y_max > 0 {
        let row = i32::from(state.scroll_y) + by;
        state.scroll_y = row.clamp(0, scroll_y_max.into()) as u16;
        state.looks_around = true;
    }
    ScrollPosition {
        scroll_y: state.scroll_y,
        scroll_y_max,
        viewport_height,
    }
}

pub(crate) fn paint_text_input(
    state: &TextInputState,
    lines: Lines,
    (focused, placeholder): (bool, Option<&str>),
    style: TextInputStyle,
    rect: Rect,
    out: &mut FrameBuffer,
) {
    let placeholder = placeholder.filter(|_| state.text().is_empty());
    let text = placeholder.unwrap_or(state.text());
    let looks = Style {
        fg: match placeholder {
            Some(_) => style.placeholder,
            None => style.fg,
        },
        bg: style.bg,
        ..Style::default()
    };
    let rows = lines.wrap(text, rect.width);
    let shown = rows.iter().skip(state.scroll_y.into());
    for (row, shown) in rect.rows().zip(shown) {
        let shown = from_column(&text[shown.clone()], state.scroll_x.into());
        out.write(row, rect.cols(), styled(&shown, looks));
    }

    let (row, col) = match placeholder {
        Some(_) if lines.max > 1 => return,
        Some(_) => (0, 0),
        None => place_of(text, &rows, state.draft.cursor),
    };
    let row = row.checked_sub(state.scroll_y.into());
    let col = col.checked_sub(state.scroll_x.into());
    let (Some(row), Some(col)) = (row, col) else {
        return;
    };
    // Of the spaces a row wraps at, only the first may fit.
    let col = col.min(usize::from(rect.width) - 1);
    if focused && row < rect.height.into() {
        let line = out.line_mut(rect.row + row as u16);
        if let Some(cell) = line.and_then(|line| line.get_mut(usize::from(rect.col) + col)) {
            cell.style.reverse = true;
            cell.style.bg = style.cursor.or(cell.style.bg);
        }
    }
}

/// `text` without its first columns. Of a wide character that is cut in half,
/// a blank is left.
fn from_column(text: &str, start: usize) -> String {
    let mut out = String::new();
    let mut col = 0;
    for ch in text.chars() {
        let end = col + char_width(ch);
        if col >= start {
            out.push(ch);
        } else if end > start {
            out.push(' ');
        }
        col = end;
    }
    out
}
