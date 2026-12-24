//! The size, the scroll offset and the drawing of a text input.

use crate::desc::{Style, TextInputStyle, WidgetDescription};
use crate::frame::{char_width, styled, text_width, FrameBuffer};
use crate::input_protocol::ScrollPosition;
use crate::instance::{InstanceState, WidgetInstance};
use crate::layout::{Constraints, Rect, Size};
use crate::widgets::text_input::rows::soft_wrapped_line_count;
use crate::widgets::text_input::TextInputState;

pub(crate) fn layout_text_input(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let WidgetDescription::TextInput {
        min_lines,
        max_lines,
        ..
    } = &inst.desc
    else {
        return Size::default();
    };
    let InstanceState::TextInput(st) = &mut inst.state else {
        return Size::default();
    };
    let viewport_w = c.max.width;
    st.viewport_width = viewport_w;
    let visible_lines = visible_line_count(&st.last_value, *min_lines, *max_lines, viewport_w);
    if *max_lines == 1 {
        sync_single_line_scroll_x(st, viewport_w);
    } else {
        st.scroll_x = 0;
        if viewport_w > 0 {
            sync_multi_line_scroll_y(st, viewport_w, visible_lines);
        }
    }
    let raw = Size {
        width: c.max.width,
        height: visible_lines.min(c.max.height),
    };
    c.constrain(raw)
}

/// Number of rows the input wants to occupy. Bounded by `[min_lines,
/// max_lines]`. Multi-line inputs (`max_lines > 1`) soft-wrap to the
/// viewport so a long buffer grows vertically up to the cap;
/// single-line inputs (`max_lines == 1`) always claim one row and rely
/// on horizontal scrolling for overflow.
#[doc(hidden)]
pub(crate) fn visible_line_count(
    value: &str,
    min_lines: u16,
    max_lines: u16,
    viewport_w: u16,
) -> u16 {
    if max_lines <= 1 {
        return min_lines.max(1);
    }
    if viewport_w == 0 {
        return min_lines;
    }
    let actual =
        crate::widgets::text_input::rows::soft_wrapped_line_count(value, viewport_w) as u32;
    actual
        .clamp(min_lines as u32, max_lines as u32)
        .min(u16::MAX as u32) as u16
}

/// Single-line cursor-tracking scroll: bump `scroll_x` so the cursor
/// stays inside `[scroll_x, scroll_x + viewport_w)`. Called once per
/// layout — viewport width is known here, so this is the natural seam
/// for the "input disappears off-screen" fix.
pub(crate) fn sync_single_line_scroll_x(
    st: &mut crate::widgets::text_input::TextInputState,
    viewport_w: u16,
) {
    if viewport_w == 0 {
        return;
    }
    // Width of the value up to the cursor — that's the cursor's logical
    // column on a single-line input.
    let prefix = &st.last_value[..st.cursor.min(st.last_value.len())];
    let cursor_col: usize = prefix.chars().map(char_width).sum();
    let scroll_x = st.scroll_x as usize;
    let viewport = viewport_w as usize;
    let new_scroll = if cursor_col < scroll_x {
        cursor_col as u16
    } else if cursor_col >= scroll_x + viewport {
        // Keep the cursor on the rightmost cell.
        (cursor_col + 1).saturating_sub(viewport) as u16
    } else {
        st.scroll_x
    };
    st.scroll_x = new_scroll;
}

/// Multi-line cursor-tracking vertical scroll. Bumps `scroll_y` so the
/// cursor's wrapped row stays inside `[scroll_y, scroll_y + visible)`.
/// Mirrors [`sync_single_line_scroll_x`] on the y-axis.
///
/// Default-anchor-to-cursor: any time the cursor moves past either edge
/// of the visible window (typing / pasting at end → past the bottom;
/// arrow-up at the top of the window → past the top), we slide the
/// window to put the cursor back in view. Above-cap content is hidden
/// off the TOP, not the bottom — Claude-style.
///
/// Suspended while `state.manual_scroll == true` — the user is wheeling
/// through the buffer and the cursor-pin would otherwise yank the
/// viewport back as soon as the next layout pass ran. We still clamp
/// against `max_scroll` so a value-shrink (submit clears buffer) drops
/// scroll_y to 0; that path also resets the latch through
/// `replace_value`.
pub(crate) fn sync_multi_line_scroll_y(
    st: &mut crate::widgets::text_input::TextInputState,
    viewport_w: u16,
    visible_lines: u16,
) {
    if visible_lines == 0 {
        return;
    }
    let rows = crate::widgets::text_input::rows::wrap_value(&st.last_value, viewport_w);
    let total = rows.len() as u32;
    let visible = visible_lines as u32;
    let scroll_y = st.scroll_y as u32;
    // Clamp first to handle a value rewrite that shrank the buffer
    // below the prior offset (e.g. submit clears value → buffer = 1
    // row, scroll_y was 5 → must reset to 0).
    let max_scroll = total.saturating_sub(visible);
    let new_scroll = scroll_y.min(max_scroll);
    if st.manual_scroll {
        // Manual-scroll latch active: leave the user's offset alone
        // (still post-clamp). Pin re-engages when an editing key or a
        // value rewrite clears the latch.
        st.scroll_y = new_scroll.min(u16::MAX as u32) as u16;
        return;
    }
    let (cursor_row, _) =
        crate::widgets::text_input::rows::cursor_in_wrap_for(&st.last_value, &rows, st.cursor);
    let cursor_row_u = cursor_row as u32;
    let mut new_scroll = new_scroll;
    if cursor_row_u < new_scroll {
        new_scroll = cursor_row_u;
    } else if cursor_row_u >= new_scroll + visible {
        new_scroll = cursor_row_u + 1 - visible;
    }
    st.scroll_y = new_scroll.min(u16::MAX as u32) as u16;
}

/// Look at other rows than the one of the cursor, until the next key.
pub(crate) fn scroll_rows(
    state: &mut TextInputState,
    min_lines: u16,
    max_lines: u16,
    rows: i32,
) -> ScrollPosition {
    let (value, width) = (&state.last_value, state.viewport_width);
    let viewport_height = visible_line_count(value, min_lines, max_lines, width);
    let total = soft_wrapped_line_count(value, width).min(u16::MAX.into()) as u16;
    let scroll_y_max = total.saturating_sub(viewport_height);
    if scroll_y_max > 0 {
        let row = i32::from(state.scroll_y) + rows;
        state.scroll_y = row.clamp(0, scroll_y_max.into()) as u16;
        state.manual_scroll = true;
    }
    ScrollPosition {
        scroll_y: state.scroll_y,
        scroll_y_max,
        viewport_height,
    }
}

pub(crate) fn paint_text_input(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (focused, placeholder, style, max_lines) = match &inst.desc {
        WidgetDescription::TextInput {
            focused,
            placeholder,
            style,
            max_lines,
            ..
        } => (*focused, placeholder.clone(), *style, *max_lines),
        _ => return,
    };
    let st = match &inst.state {
        InstanceState::TextInput(s) => s,
        _ => return,
    };
    let value = st.last_value.as_str();
    let style = style.unwrap_or_default();

    let body_style = body_style_for(&style);
    let placeholder_style = placeholder_style_for(&style);
    let is_placeholder_run = value.is_empty() && placeholder.is_some();

    if max_lines > 1 {
        // Soft-wrap: paint each wrapped row.
        let display_value: &str = if is_placeholder_run {
            placeholder.as_deref().unwrap_or_default()
        } else {
            value
        };
        let rows = crate::widgets::text_input::rows::wrap_value(display_value, rect.width);
        let scroll_y = st.scroll_y as usize;
        for r in 0..rect.height as usize {
            let row_y = rect.row.saturating_add(r as u16);
            let row_idx = scroll_y + r;
            let row = rows.get(row_idx);
            let slice = match row {
                Some(rw) => {
                    let lo = rw.start_byte.min(display_value.len());
                    let hi = rw.end_byte.min(display_value.len());
                    &display_value[lo..hi]
                }
                None => "",
            };
            let run_style = if is_placeholder_run {
                placeholder_style
            } else {
                body_style
            };
            out.write(row_y, rect.cols(), styled(slice, run_style));
        }
        if focused && !is_placeholder_run {
            paint_cursor_wrapped(rect, out, st, value, &rows, &style);
        }
        return;
    }

    // Single-line: horizontal scroll model unchanged.
    let lines: Vec<&str> = if is_placeholder_run {
        vec![placeholder.as_deref().unwrap_or_default()]
    } else if value.is_empty() {
        vec![""]
    } else {
        value.split('\n').collect()
    };

    let scroll_y = st.scroll_y as usize;
    let scroll_x = st.scroll_x as usize;

    for r in 0..rect.height as usize {
        let row = rect.row.saturating_add(r as u16);
        let line_idx = scroll_y + r;
        let line = lines.get(line_idx).copied().unwrap_or("");
        let visible: String = take_columns_from(line, scroll_x, rect.width as usize);
        let run_style = if is_placeholder_run {
            placeholder_style
        } else {
            body_style
        };
        out.write(row, rect.cols(), styled(&visible, run_style));
    }

    // Cursor: only paint a visible cursor when focused. The painter draws
    // a reverse-video cell at the cursor position. This is the engine's
    // default; users can theme via `style.cursor`.
    if focused {
        paint_cursor(rect, out, st, value, &style);
    }
}

/// Cursor painter for soft-wrapped multi-line text_input. Maps the
/// byte cursor through the wrapped layout to a `(visual_row, col)`
/// pair, then draws a reverse-video cell at that position (clipped to
/// the viewport).
pub(crate) fn paint_cursor_wrapped(
    rect: Rect,
    out: &mut FrameBuffer,
    st: &crate::widgets::text_input::TextInputState,
    value: &str,
    rows: &[crate::widgets::text_input::rows::WrappedRow],
    style: &TextInputStyle,
) {
    let (visual_row, col) =
        crate::widgets::text_input::rows::cursor_in_wrap_for(value, rows, st.cursor);
    let scroll_y = st.scroll_y as usize;
    if visual_row < scroll_y {
        return;
    }
    let row_within = visual_row - scroll_y;
    if row_within >= rect.height as usize {
        return;
    }
    if col >= rect.width as usize {
        return;
    }
    let row = rect.row.saturating_add(row_within as u16);
    mark_cursor(out, row, rect.col.saturating_add(col as u16), style);
}

fn mark_cursor(out: &mut FrameBuffer, row: u16, col: u16, style: &TextInputStyle) {
    let cell = out
        .line_mut(row)
        .and_then(|line| line.get_mut(col as usize));
    if let Some(cell) = cell {
        cell.style.reverse = true;
        cell.style.bg = style.cursor.or(cell.style.bg);
    }
}

pub(crate) fn paint_cursor(
    rect: Rect,
    out: &mut FrameBuffer,
    st: &crate::widgets::text_input::TextInputState,
    value: &str,
    style: &TextInputStyle,
) {
    // Find the (line_idx, col_within_line) of the cursor.
    let (line_idx, col) = cursor_visual_position(value, st.cursor);
    let scroll_y = st.scroll_y as usize;
    let scroll_x = st.scroll_x as usize;
    if line_idx < scroll_y {
        return;
    }
    let row_within = line_idx - scroll_y;
    if row_within >= rect.height as usize {
        return;
    }
    if col < scroll_x {
        return;
    }
    let col_within = col - scroll_x;
    if col_within >= rect.width as usize {
        return;
    }
    let row = rect.row.saturating_add(row_within as u16);
    let col_abs = rect.col.saturating_add(col_within as u16);

    mark_cursor(out, row, col_abs, style);
}

pub(crate) fn body_style_for(style: &TextInputStyle) -> Style {
    Style {
        fg: style.fg,
        bg: style.bg,
        bold: false,
        italic: false,
        underline: false,
        reverse: false,
        strikethrough: false,
    }
}

pub(crate) fn placeholder_style_for(style: &TextInputStyle) -> Style {
    Style {
        fg: style.placeholder,
        bg: style.bg,
        bold: false,
        italic: false,
        underline: false,
        reverse: false,
        strikethrough: false,
    }
}

/// Cursor visual position: `(line_index, column_within_line)` where
/// `line_index` counts from 0 and column is the cell-width prefix sum
/// from the line start to the cursor offset.
pub(crate) fn cursor_visual_position(value: &str, cursor: usize) -> (usize, usize) {
    let cursor = cursor.min(value.len());
    let before = &value[..cursor];
    let line_idx = before.bytes().filter(|b| *b == b'\n').count();
    let last_nl = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_prefix = &before[last_nl..];
    let col = text_width(line_prefix);
    (line_idx, col)
}

/// Take up to `width` columns from `s` starting at column `start`.
pub(crate) fn take_columns_from(s: &str, start: usize, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut col = 0usize;
    let mut out = String::new();
    for ch in s.chars() {
        let w = char_width(ch);
        if col + w <= start {
            col += w;
            continue;
        }
        if col >= start + width {
            break;
        }
        // If the char straddles the start, emit a space to keep
        // alignment.
        if col < start {
            for _ in 0..(start - col) {
                out.push(' ');
            }
            col = start;
        }
        if col + w > start + width {
            break;
        }
        out.push(ch);
        col += w;
    }
    out
}
