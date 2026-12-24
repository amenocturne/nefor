//! A window over a child that may be taller than it, with a scrollbar.

use crate::desc::{ScrollableStyle, ScrollbarMode, StickTo, Style};
use crate::frame::{FrameBuffer, StyledChar};
use crate::instance::WidgetInstance;
use crate::layout::{layout, paint, Constraints, Rect, Size};

/// Rows the wheel scrolls at once.
pub(crate) const WHEEL_STEP_ROWS: u16 = 3;

/// Which rows of the content the window shows.
#[derive(Debug)]
pub(crate) struct ScrollableState {
    pub(crate) scroll_y: u16,
    /// Both heights are from when the list was last drawn.
    pub(crate) content_height: u16,
    pub(crate) viewport_height: u16,
    /// Whether the list was at its end or start, so that a sticky one stays
    /// there when the content grows.
    at_end: bool,
    at_start: bool,
    /// Rows to keep in sight until a person or the config scrolls.
    revealed: Option<(u16, u16)>,
}

impl Default for ScrollableState {
    fn default() -> Self {
        Self {
            scroll_y: 0,
            content_height: 0,
            viewport_height: 0,
            at_end: true,
            at_start: true,
            revealed: None,
        }
    }
}

impl ScrollableState {
    pub(crate) fn scroll_y_max(&self) -> u16 {
        self.content_height.saturating_sub(self.viewport_height)
    }

    pub(crate) fn scroll_to(&mut self, y: u16) {
        self.revealed = None;
        self.move_to(y);
    }

    pub(crate) fn scroll_by(&mut self, rows: i32) {
        let y = i32::from(self.scroll_y).saturating_add(rows);
        self.scroll_to(y.clamp(0, u16::MAX.into()) as u16);
    }

    /// Scroll only as far as needed to show the rows from `start` up to but
    /// not including `end`.
    pub(crate) fn reveal(&mut self, start: u16, end: u16) {
        self.revealed = Some((start, end));
        if start < self.scroll_y {
            self.move_to(start);
        } else {
            let first = end.saturating_sub(self.viewport_height);
            self.move_to(self.scroll_y.max(first));
        }
    }

    fn move_to(&mut self, y: u16) {
        self.scroll_y = y.min(self.scroll_y_max());
        self.at_end = self.scroll_y == self.scroll_y_max();
        self.at_start = self.scroll_y == 0;
    }

    /// Find the place for this drawing: the content and the window may have
    /// other heights than in the last one.
    fn settle(&mut self, stick_to: Option<StickTo>, viewport_height: u16) {
        self.viewport_height = viewport_height;
        let max = self.scroll_y_max();
        self.scroll_y = match stick_to {
            Some(StickTo::End) if self.at_end => max,
            Some(StickTo::Start) if self.at_start => 0,
            _ => self.scroll_y.min(max),
        };
        if let Some((start, end)) = self.revealed {
            self.reveal(start, end);
        }
        self.at_end = max - self.scroll_y <= 1;
        self.at_start = self.scroll_y <= 1;
    }

    /// Columns for the content: a scrollbar takes one of `width`.
    pub(crate) fn content_width(&self, scrollbar: ScrollbarMode, width: u16) -> u16 {
        let bar = match scrollbar {
            ScrollbarMode::Always => true,
            ScrollbarMode::Auto => self.scroll_y_max() > 0,
            ScrollbarMode::Never => false,
        };
        width.saturating_sub(bar.into())
    }
}

pub(crate) fn layout_scrollable(
    scrollbar: ScrollbarMode,
    state: &mut ScrollableState,
    child: &mut WidgetInstance,
    c: Constraints,
) -> Size {
    let Size { width, height } = c.max;
    if width == 0 || height == 0 {
        return c.min;
    }
    let of_any_height = |width| {
        Constraints::up_to(Size {
            width,
            height: u16::MAX,
        })
    };
    state.viewport_height = height;
    state.content_height = layout(child, of_any_height(width)).height;
    let content_width = state.content_width(scrollbar, width);
    if content_width < width {
        state.content_height = layout(child, of_any_height(content_width)).height;
    }
    c.max
}

pub(crate) fn paint_scrollable(
    (scrollbar, stick_to, style): (ScrollbarMode, Option<StickTo>, ScrollableStyle),
    state: &mut ScrollableState,
    child: &mut WidgetInstance,
    rect: Rect,
    out: &mut FrameBuffer,
) {
    state.settle(stick_to, rect.height);
    let content = Size {
        width: state.content_width(scrollbar, rect.width),
        height: state.content_height,
    };
    let mut window = FrameBuffer::part(
        Size {
            width: content.width,
            height: rect.height,
        },
        state.scroll_y,
    );
    paint(child, Rect::whole(content), &mut window);
    let cols = usize::from(rect.col)..usize::from(rect.col + content.width);
    for (row, shown) in rect.rows().zip(&mut window.lines) {
        if let Some(line) = out.line_mut(row) {
            line[cols.clone()].swap_with_slice(shown);
        }
    }
    if content.width < rect.width {
        let col = rect.col + content.width;
        for (row, on_thumb) in rect.rows().zip(thumb_rows(state)) {
            let (ch, fg) = match on_thumb {
                true => ('█', style.thumb.or(style.scrollbar_fg)),
                false => ('│', style.scrollbar_fg),
            };
            let bg = style.scrollbar_bg;
            let style = Style {
                fg,
                bg,
                ..Style::default()
            };
            out.write(row, col..col + 1, [StyledChar::new(ch, style)]);
        }
    }
}

/// For each row of the scrollbar, whether the thumb covers it. The thumb is
/// to the bar as the window is to the content.
fn thumb_rows(state: &ScrollableState) -> impl Iterator<Item = bool> {
    let window = u32::from(state.viewport_height);
    let height = (window * window)
        .checked_div(state.content_height.into())
        .map_or(0, |height| height.clamp(1, window));
    let top = (u32::from(state.scroll_y) * (window - height))
        .checked_div(state.scroll_y_max().into())
        .unwrap_or(0);
    (0..window).map(move |row| (top..top + height).contains(&row))
}
