//! A window over a child taller than itself, with a scrollbar.

use crate::desc::{ScrollableStyle, ScrollbarMode, StickTo, Style, WidgetDescription};
use crate::frame::write_run;
use crate::frame::{Cell, FrameBuffer};
use crate::instance::{InstanceState, WidgetInstance};
use crate::layout::{layout, paint, Constraints, Rect, Size};

/// Per-instance state preserved across `view` rebuilds via the reconciler.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrollableState {
    /// Vertical scroll offset, in cells, into the child's content. `0` =
    /// top of content visible at top of viewport.
    pub scroll_y: u16,
    /// Child height from the last layout pass.
    pub content_height: u16,
    /// Most recent viewport height (the scrollable's own measured size).
    pub viewport_height: u16,
    /// Whether the prior render had `scroll_y == scroll_y_max` (i.e. the
    /// viewport sat at the bottom). Drives `stick_to = "end"` auto-pin
    /// when content grows. `true` for first paint so chat-style transcripts
    /// land pinned.
    pub was_at_end: bool,
    /// Whether the prior render had `scroll_y == 0` (top). Drives
    /// `stick_to = "start"` so an explicit start-anchor stays put when
    /// content grows above what was visible.
    pub was_at_start: bool,
    /// Whether the state has been seeded by at least one paint pass. Used
    /// to detect first-paint so `stick_to = "end"` lands at the bottom on
    /// initial mount even before the user scrolls.
    pub seeded: bool,
    /// Passive reveal anchor maintained across geometry changes. Keyboard
    /// navigation sets it; direct scrolling clears it so wheel input owns the
    /// viewport until navigation chooses another row.
    pub reveal_range: Option<(u16, u16)>,
}

impl ScrollableState {
    /// Current maximum scroll offset given cached geometry. Returns `0`
    /// when content fits inside the viewport.
    pub fn scroll_y_max(&self) -> u16 {
        self.content_height.saturating_sub(self.viewport_height)
    }
}

/// Default rows-per-wheel-notch (matches the legacy chat plugin's choice).
pub const WHEEL_STEP_ROWS: u16 = 3;

/// Apply a wheel notch to `state`, clamping against the cached geometry.
/// Positive `delta` scrolls down (toward end); negative scrolls up.
///
/// Also refreshes the `was_at_end` / `was_at_start` bookkeeping so the
/// next paint pass observes the user's new position immediately. Without
/// this, a wheel scroll from the bottom would clamp `scroll_y` correctly
/// but leave `was_at_end = true` from the prior frame, and the next
/// `paint_scrollable` would re-pin to the bottom under `stick_to = end`
/// — making the transcript look "not scrollable" until content grew.
/// The Lua API path (`apply_scroll_command`) used to mirror this update
/// itself; sinking it here keeps wheel and `tui.scroll_by` symmetric.
pub fn scroll_by_signed(state: &mut ScrollableState, delta: i32) {
    state.reveal_range = None;
    let max = state.scroll_y_max();
    let next = (state.scroll_y as i32)
        .saturating_add(delta)
        .clamp(0, max as i32);
    set_scroll_y(state, next as u16);
}

/// Move the viewport only as far as needed to reveal the half-open content
/// range `[start, end)`. Callers describe content geometry; this function
/// remains the single owner of offset, bounds, and sticky-anchor math.
pub fn reveal_range(state: &mut ScrollableState, start: u16, end: u16) {
    state.reveal_range = Some((start, end));
    let viewport_end = state.scroll_y.saturating_add(state.viewport_height);
    let next = if start < state.scroll_y {
        start
    } else if end > viewport_end {
        end.saturating_sub(state.viewport_height)
    } else {
        state.scroll_y
    };
    set_scroll_y(state, next);
}

pub(crate) fn set_scroll_y(state: &mut ScrollableState, offset: u16) {
    let max = state.scroll_y_max();
    state.scroll_y = offset.min(max);
    state.was_at_end = state.scroll_y == max;
    state.was_at_start = state.scroll_y == 0;
}

/// Whether this scrollable should reserve a column for the scrollbar
/// gutter, given its visibility policy + cached geometry. The reserved
/// column is consistent between layout and paint so the child sees the
/// same constraints in both passes.
pub(crate) fn scrollbar_visible(
    mode: ScrollbarMode,
    content_height: u16,
    viewport_height: u16,
) -> bool {
    let overflows = content_height > viewport_height;
    match mode {
        ScrollbarMode::Always => true,
        ScrollbarMode::Auto => overflows,
        ScrollbarMode::Never => false,
    }
}

pub(crate) fn layout_scrollable(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let mode = match &inst.last_desc {
        WidgetDescription::Scrollable { scrollbar, .. } => *scrollbar,
        _ => {
            tracing::warn!("layout_scrollable: kind/desc mismatch");
            return c.constrain(Size::default());
        }
    };

    // The scrollable claims its parent's max bounds. Then we lay the
    // child out under unbounded vertical extent so its returned size is
    // the natural content height.
    let viewport_w = c.max_width;
    let viewport_h = c.max_height;
    if viewport_w == 0 || viewport_h == 0 {
        return c.constrain(Size::default());
    }

    // Pass 1 — measure child without reserving the gutter so we know if
    // overflow is real (in `Auto` mode the gutter reservation depends on
    // whether content actually overflows).
    let prelim_w = viewport_w;
    let prelim_constraints = Constraints {
        min_width: 0,
        max_width: prelim_w,
        min_height: 0,
        max_height: u16::MAX,
    };
    let prelim_size = match inst.children.first_mut() {
        Some(child) => layout(child, prelim_constraints),
        None => Size::default(),
    };
    let show_bar = scrollbar_visible(mode, prelim_size.height, viewport_h);

    // Pass 2 — when the gutter is visible, re-measure the child with the
    // reduced inner width so wrapping reflects the post-gutter geometry.
    // (Skipping pass 2 when the gutter is hidden keeps measurement cheap.)
    let inner_w = if show_bar {
        viewport_w.saturating_sub(1)
    } else {
        viewport_w
    };
    let final_size = if show_bar && inner_w != prelim_w {
        let final_constraints = Constraints {
            min_width: 0,
            max_width: inner_w,
            min_height: 0,
            max_height: u16::MAX,
        };
        match inst.children.first_mut() {
            Some(child) => layout(child, final_constraints),
            None => Size::default(),
        }
    } else {
        prelim_size
    };

    if let InstanceState::Scrollable(s) = &mut inst.state {
        s.content_height = final_size.height;
        s.viewport_height = viewport_h;
    }

    c.constrain(Size {
        width: viewport_w,
        height: viewport_h,
    })
}

pub(crate) fn paint_scrollable(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (mode, stick_to, style) = match &inst.last_desc {
        WidgetDescription::Scrollable {
            scrollbar,
            stick_to,
            style,
            ..
        } => (*scrollbar, *stick_to, *style),
        _ => return,
    };
    if rect.width == 0 || rect.height == 0 {
        return;
    }

    // Read the geometry the layout pass cached, then settle the final
    // scroll_y (apply stick_to, clamp to max). We mutate state through a
    // small scope so the borrow doesn't fight the child paint below.
    let (scroll_y, content_height, show_bar, inner_w) = {
        let st = match &mut inst.state {
            InstanceState::Scrollable(s) => s,
            _ => return,
        };
        let viewport_h = rect.height;
        st.viewport_height = viewport_h;
        let content_height = st.content_height;
        let show_bar = scrollbar_visible(mode, content_height, viewport_h);
        let inner_w = if show_bar {
            rect.width.saturating_sub(1)
        } else {
            rect.width
        };
        let max = content_height.saturating_sub(viewport_h);

        // Stick-to handling: pin to the relevant edge before we render
        // when the stickiness flag is still set. First-paint counts as
        // sticky in both directions so transcripts mounted at-bottom
        // stay there before any wheel/key events have moved them.
        let scroll_y = match stick_to {
            Some(StickTo::End) if !st.seeded || st.was_at_end => max,
            Some(StickTo::Start) if !st.seeded || st.was_at_start => 0,
            _ => st.scroll_y.min(max),
        };
        st.scroll_y = scroll_y;
        if let Some((start, end)) = st.reveal_range {
            crate::widgets::scrollable::reveal_range(st, start, end);
        }
        let scroll_y = st.scroll_y;
        // Update edge bookkeeping so the next paint pass observes a
        // fresh `was_at_*` snapshot. Once content settles, content_height
        // stays small enough to fit, max == 0 so both edges are true.
        st.was_at_end = max.saturating_sub(scroll_y) <= 1;
        st.was_at_start = scroll_y <= 1;
        st.seeded = true;
        (scroll_y, content_height, show_bar, inner_w)
    };

    let content_w = inner_w;
    let viewport_h = rect.height;
    let scratch_w = content_w.max(1);
    let scratch_h = viewport_h.min(content_height).max(1);
    let mut scratch = FrameBuffer::with_offset(scratch_w, scratch_h, scroll_y as usize);
    if let Some(child) = inst.children.first_mut() {
        let child_rect = Rect {
            row: 0,
            col: 0,
            width: content_w,
            height: content_height,
        };
        paint(child, child_rect, &mut scratch);
    }

    // Copy the scratch buffer (which contains only the visible window)
    // directly into the output framebuffer.
    for r in 0..viewport_h as usize {
        let Some(dst_row) = out.resolve_row(rect.row as usize + r) else {
            continue;
        };
        let dst_line = &mut out.lines[dst_row];
        let src_line = scratch.lines.get(r);
        for col in 0..content_w as usize {
            let dst_col = rect.col as usize + col;
            if dst_col >= dst_line.cells.len() {
                break;
            }
            dst_line.cells[dst_col] = src_line
                .and_then(|l| l.cells.get(col))
                .cloned()
                .unwrap_or_else(Cell::blank);
        }
    }

    if show_bar {
        paint_scrollbar(rect, out, content_height, viewport_h, scroll_y, &style);
    }
}

/// Paint the scrollbar gutter in the rect's last column — track + thumb.
/// Thumb position is proportional to `scroll_y / scroll_y_max`; size is
/// proportional to `viewport / content`, with a one-row floor so it stays
/// visible on tiny viewports.
pub(crate) fn paint_scrollbar(
    rect: Rect,
    out: &mut FrameBuffer,
    content_height: u16,
    viewport_height: u16,
    scroll_y: u16,
    style: &Option<ScrollableStyle>,
) {
    let col = rect.col + rect.width.saturating_sub(1);
    let (track_style, thumb_style) = scrollbar_styles(style);

    // Track first — fill every row in the gutter so the thumb overdraws.
    for r in 0..rect.height as usize {
        let row = rect.row.saturating_add(r as u16);
        write_run(out, row, col, "│", &track_style);
    }

    if content_height == 0 || viewport_height == 0 {
        return;
    }
    let viewport_h = viewport_height as u32;
    let content_h = content_height as u32;
    let scroll_y_u = scroll_y as u32;

    let thumb_h = ((viewport_h * viewport_h) / content_h).max(1) as u16;
    let thumb_h = thumb_h.min(viewport_height);
    let track_room = viewport_height.saturating_sub(thumb_h) as u32;
    let scroll_room = content_h.saturating_sub(viewport_h);
    let thumb_top = (scroll_y_u * track_room)
        .checked_div(scroll_room)
        .unwrap_or(0) as u16;

    for r in 0..thumb_h as usize {
        let row = rect.row.saturating_add(thumb_top + r as u16);
        write_run(out, row, col, "█", &thumb_style);
    }
}

/// Resolve user style overrides into `(track_style, thumb_style)`. Both
/// fall back to neutral `Style::default()` when nothing is set, per the
/// no-default-styling rule.
pub(crate) fn scrollbar_styles(style: &Option<ScrollableStyle>) -> (Style, Style) {
    let s = style.unwrap_or_default();
    let track = Style {
        fg: s.scrollbar_fg,
        bg: s.scrollbar_bg,
        ..Style::default()
    };
    let thumb = Style {
        fg: s.thumb.or(s.scrollbar_fg),
        bg: s.scrollbar_bg,
        ..Style::default()
    };
    (track, thumb)
}

#[cfg(test)]
mod tests;
