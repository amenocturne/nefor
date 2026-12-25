//! A list: a window over a child of any height, with a scrollbar while it is taller.

use serde::Deserialize;

use crate::frame::{Cell, Frame};
use crate::layout::{Limits, Rect, Size};
use crate::protocol::Position;
use crate::style::Style;
use crate::widget::Node;

#[derive(Debug, Deserialize)]
pub(crate) struct Scrollable {
    pub(crate) key: String,
    pub(crate) child: Box<Node>,
    /// Stay at the end when the content grows, until a person scrolls up.
    #[serde(default)]
    stick_to_end: bool,
    #[serde(skip)]
    pub(crate) state: ScrollState,
}

/// Which rows of the content the window shows.
#[derive(Debug)]
pub(crate) struct ScrollState {
    pub(crate) first_row: usize,
    /// Both heights are from when the list was last laid out.
    content_height: usize,
    height: usize,
    /// Whether the list was at its end, so that a sticky one stays there.
    at_end: bool,
    /// Rows to keep in sight until a person or the config scrolls.
    revealed: Option<(usize, usize)>,
}

impl Default for ScrollState {
    fn default() -> Self {
        Self {
            first_row: 0,
            content_height: 0,
            height: 0,
            at_end: true,
            revealed: None,
        }
    }
}

impl ScrollState {
    fn last_place(&self) -> usize {
        self.content_height.saturating_sub(self.height)
    }

    pub(crate) fn scroll_to(&mut self, row: usize) {
        self.revealed = None;
        self.move_to(row);
    }

    pub(crate) fn scroll_by(&mut self, rows: isize) {
        self.scroll_to(self.first_row.saturating_add_signed(rows));
    }

    /// Scroll only as far as needed to show the rows from `start` up to but not including
    /// `end`.
    pub(crate) fn reveal(&mut self, start: usize, end: usize) {
        self.revealed = Some((start, end));
        let first_with_end = end.saturating_sub(self.height);
        if start < self.first_row {
            self.move_to(start);
        } else {
            self.move_to(self.first_row.max(first_with_end));
        }
    }

    fn move_to(&mut self, row: usize) {
        self.first_row = row.min(self.last_place());
        self.at_end = self.first_row == self.last_place();
    }

    /// Find the place for this frame: the content and the window may have other heights than
    /// in the last one.
    fn settle(&mut self, stick_to_end: bool, height: usize) {
        self.height = height;
        let last = self.last_place();
        self.first_row = match stick_to_end && self.at_end {
            true => last,
            false => self.first_row.min(last),
        };
        if let Some((start, end)) = self.revealed {
            self.reveal(start, end);
        }
        // Close to the end counts as the end: a row more or less, as when text wraps anew,
        // must not stop a transcript from following what comes.
        self.at_end = last - self.first_row <= 1;
    }

    /// For each row of the scrollbar, whether the thumb covers it. The thumb is to the bar as
    /// the window is to the content.
    fn thumb(&self) -> impl Iterator<Item = bool> {
        let height = self.height;
        let thumb = (height * height / self.content_height).clamp(1, height);
        let top = self.first_row * (height - thumb) / self.last_place();
        (0..height).map(move |row| (top..top + thumb).contains(&row))
    }
}

impl Scrollable {
    pub(crate) fn position(&self) -> Position {
        Position {
            target_key: self.key.clone(),
            scroll_y: self.state.first_row,
            scroll_y_max: self.state.last_place(),
            viewport_height: self.state.height,
        }
    }

    /// The size of all it can show, in a window as wide as `width`.
    pub(crate) fn content_size(&self, width: usize) -> Size {
        let has_scrollbar = self.state.last_place() > 0;
        Size {
            width: width.saturating_sub(usize::from(has_scrollbar)),
            height: self.state.content_height,
        }
    }

    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        let Size { width, height } = limits.max;
        if width == 0 || height == 0 {
            return limits.min;
        }
        self.state.height = height;
        self.lay_out_content(width);
        let beside_scrollbar = self.content_size(width).width;
        if beside_scrollbar < width {
            self.lay_out_content(beside_scrollbar);
        }
        limits.max
    }

    fn lay_out_content(&mut self, width: usize) {
        let height = usize::MAX;
        let limits = Limits::up_to(Size { width, height });
        self.state.content_height = self.child.lay_out(limits).height;
    }

    pub(crate) fn draw(&mut self, rect: Rect, out: &mut Frame) {
        self.state.settle(self.stick_to_end, rect.size.height);
        let content = Rect {
            row: 0,
            col: rect.col,
            size: self.content_size(rect.size.width),
        };
        out.scrolled(rect.rows(), self.state.first_row, |out| {
            self.child.draw(content, out);
        });
        let scrollbar = content.cols().end..rect.cols().end;
        if !scrollbar.is_empty() {
            for (row, is_thumb) in rect.rows().zip(self.state.thumb()) {
                let ch = if is_thumb { '█' } else { '│' };
                out.write(row, scrollbar.clone(), [Cell::new(ch, Style::default())]);
            }
        }
    }
}
