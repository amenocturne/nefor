//! The size of a text input, the part of the draft it shows, and its looks.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::rows::{place_of, wrap};
use super::TextInputState;
use crate::desc::{Style, TextInputStyle};
use crate::frame::{FrameBuffer, StyledChar};
use crate::input_protocol::ScrollPosition;
use crate::layout::{Constraints, Rect, Size};
use crate::letters::{letters, text_width};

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
    let selected = state.draft.selection().filter(|_| focused);
    let selected = selected.unwrap_or_default();
    let selected_looks = Style {
        bg: style.selection_bg.or(looks.bg),
        reverse: style.selection_bg.is_none(),
        ..looks
    };
    let rows = lines.wrap(text, rect.width);
    let next = rows.iter().skip(1).map(|row| row.start).chain([text.len()]);
    let shown = rows.iter().zip(next).skip(state.scroll_y.into());
    for (row, (shown, next)) in rect.rows().zip(shown) {
        // Of the spaces and the line break behind a row, one blank is seen if
        // any is selected.
        let behind = selected.start.max(shown.end);
        let behind =
            (behind < selected.end.min(next)).then_some(StyledChar::new(' ', selected_looks));
        let looks_at = |at| match selected.contains(&at) {
            true => selected_looks,
            false => looks,
        };
        let chars = letters(&text[shown.clone()])
            .map(|letter| StyledChar::letter(&letter, looks_at(shown.start + letter.at)))
            .chain(behind);
        out.write(row, rect.cols(), from_column(chars, state.scroll_x.into()));
    }
    // Without a color of its own, a selection looks like the cursor, which is
    // at the end of it that moves.
    if style.selection_bg.is_none() && !selected.is_empty() {
        return;
    }

    let (row, col) = place_of(text, &rows, state.draft.cursor);
    let row = row.checked_sub(state.scroll_y.into());
    let col = col.checked_sub(state.scroll_x.into());
    let (Some(row), Some(col)) = (row, col) else {
        return;
    };
    // Of the spaces a row wraps at, only the first may fit.
    let col = col.min(usize::from(rect.width) - 1);
    if focused && row < rect.height.into() {
        let line = out.line_mut(rect.row + row as u16);
        let cells = line.into_iter().flatten().take(rect.cols().end.into());
        // A joined emoji has a cell for each of its parts.
        let letter = text[state.draft.cursor..].graphemes(true).next();
        let width = letter.map_or(0, text_width).max(1);
        for cell in cells.skip(usize::from(rect.col) + col).take(width) {
            cell.style.reverse = true;
            cell.style.bg = style.cursor.or(cell.style.bg);
        }
    }
}

/// `chars` without their first columns. Of a wide character that is cut in
/// half, a blank is left.
fn from_column(
    chars: impl Iterator<Item = StyledChar>,
    start: usize,
) -> impl Iterator<Item = StyledChar> {
    let mut col = 0;
    chars.filter_map(move |styled| {
        let is_whole = col >= start;
        col += styled.width();
        let blank = || StyledChar::new(' ', styled.style);
        match is_whole {
            true => Some(styled),
            false => (col > start).then(blank),
        }
    })
}
