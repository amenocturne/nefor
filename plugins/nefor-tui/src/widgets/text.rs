//! Plain text and text made of styled spans.

use crate::desc::WidgetDescription;
use crate::frame::FrameBuffer;
use crate::frame::{
    blank_run, char_width, string_width, styled_chars_from_spans, write_run, write_styled_row,
    StyledChar,
};
use crate::instance::WidgetInstance;
use crate::layout::{Constraints, Rect, Size};
#[cfg(not(debug_assertions))]
use crate::wrap::take_columns;
use crate::wrap::{wrap_styled, wrap_text};

pub(crate) fn layout_text(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let (content, wrap) = match &inst.last_desc {
        WidgetDescription::Text { content, wrap, .. } => (content.clone(), *wrap),
        _ => {
            tracing::warn!("layout_text: kind/desc mismatch");
            return Size::default();
        }
    };
    let rows = wrap_text(&content, c.max_width, wrap);
    let height = rows.len() as u16;
    let width = rows
        .iter()
        .map(|r| string_width(r) as u16)
        .max()
        .unwrap_or(0);
    let raw = Size { width, height };
    c.constrain(raw)
}

pub(crate) fn paint_text(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (content, style, wrap) = match &inst.last_desc {
        WidgetDescription::Text {
            content,
            style,
            wrap,
            ..
        } => (content.as_str(), style.unwrap_or_default(), *wrap),
        _ => return,
    };
    let rows = wrap_text(content, rect.width, wrap);
    let written_rows = rows.len().min(rect.height as usize);
    for (i, line) in rows.into_iter().enumerate() {
        if i as u16 >= rect.height {
            break;
        }
        // Spec invariant #3: width-clamped render contract. wrap_text is
        // expected to already produce ≤ rect.width-wide rows; the assert
        // catches algorithm bugs early in debug builds and silently
        // truncates in release so a buggy render never bleeds past the
        // allotted column count.
        let safe = enforce_width_contract(&line, rect.width);
        let row = rect.row.saturating_add(i as u16);
        let row_w = string_width(&safe) as u16;
        write_run(out, row, rect.col, &safe, &style);
        // Occlusion contract: a leaf text widget owns the entire rect
        // its parent allocated, not just the cells the glyphs fall on.
        // When the painted line is narrower than `rect.width`, blank
        // out the trailing cells with the same style — this is what
        // makes `tui.text { style = { bg = ... }}` a reliable solid
        // overlay in stack composition. Without it, anything painted
        // earlier (lower z-order) bleeds through the gap.
        if row_w < rect.width {
            let blank_col = rect.col.saturating_add(row_w);
            let blank_w = rect.width - row_w;
            blank_run(out, row, blank_col, blank_w, &style);
        }
    }
    // Same idea on the cross axis: rows the wrap didn't produce still
    // belong to this widget, so styled blanks fill the remainder.
    for i in written_rows..rect.height as usize {
        let row = rect.row.saturating_add(i as u16);
        blank_run(out, row, rect.col, rect.width, &style);
    }
}

#[cfg(debug_assertions)]
pub(crate) fn enforce_width_contract(line: &str, max_width: u16) -> std::borrow::Cow<'_, str> {
    let w = string_width(line);
    debug_assert!(
        w <= max_width as usize,
        "leaf paint exceeded width: line {w} cols > rect {max_width} cols ({line:?})"
    );
    std::borrow::Cow::Borrowed(line)
}

#[cfg(not(debug_assertions))]
pub(crate) fn enforce_width_contract(line: &str, max_width: u16) -> std::borrow::Cow<'_, str> {
    if string_width(line) > max_width as usize {
        std::borrow::Cow::Owned(take_columns(line, max_width))
    } else {
        std::borrow::Cow::Borrowed(line)
    }
}

pub(crate) fn layout_spans(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let (spans, wrap) = match &inst.last_desc {
        WidgetDescription::Spans { spans, wrap, .. } => (spans.clone(), *wrap),
        _ => {
            tracing::warn!("layout_spans: kind/desc mismatch");
            return Size::default();
        }
    };
    let rows = wrap_styled(&styled_chars_from_spans(&spans), c.max_width, wrap);
    measure_styled_rows(&rows, c)
}

pub(crate) fn paint_spans(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (spans, wrap) = match &inst.last_desc {
        WidgetDescription::Spans { spans, wrap, .. } => (spans.clone(), *wrap),
        _ => return,
    };
    let rows = wrap_styled(&styled_chars_from_spans(&spans), rect.width, wrap);
    paint_styled_rows(&rows, rect, out);
}

pub(crate) fn measure_styled_rows(rows: &[Vec<StyledChar>], c: Constraints) -> Size {
    let height = rows.len() as u16;
    let width = rows
        .iter()
        .map(|r| r.iter().map(|sc| char_width(sc.ch) as u16).sum::<u16>())
        .max()
        .unwrap_or(0);
    c.constrain(Size { width, height })
}

pub(crate) fn paint_styled_rows(rows: &[Vec<StyledChar>], rect: Rect, out: &mut FrameBuffer) {
    for (i, row) in rows.iter().enumerate() {
        if i as u16 >= rect.height {
            break;
        }
        let r = rect.row.saturating_add(i as u16);
        write_styled_row(out, r, rect.col, rect.width, row);
    }
}
