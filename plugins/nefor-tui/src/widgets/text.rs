//! Plain text and text made of styled spans.

use std::borrow::Cow;

use crate::desc::WidgetDescription;
use crate::frame::{char_width, styled_spans, text_width, FrameBuffer, StyledChar};
use crate::instance::WidgetInstance;
use crate::layout::{Constraints, Rect, Size};
use crate::wrap::{wrap_styled, wrap_text};

pub(crate) fn layout_text(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let WidgetDescription::Text { content, wrap, .. } = &inst.last_desc else {
        return Size::default();
    };
    let rows = wrap_text(content, c.max_width, *wrap);
    let width = rows.iter().map(|row| text_width(row)).max().unwrap_or(0);
    c.constrain(Size {
        width: width as u16,
        height: rows.len() as u16,
    })
}

/// A text owns its whole rectangle: with a background it hides everything
/// under it, also where it has no characters.
pub(crate) fn paint_text(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let WidgetDescription::Text {
        content,
        style,
        wrap,
        ..
    } = &inst.last_desc
    else {
        return;
    };
    let rows = wrap_text(content, rect.width, *wrap);
    let mut rows = rows.iter();
    for row in rect.rows() {
        let text = rows.next().map_or("", |text| text);
        out.write_filled(row, rect.cols(), text, style.unwrap_or_default());
    }
}

pub(crate) fn layout_spans(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let WidgetDescription::Spans { spans, wrap, .. } = &inst.last_desc else {
        return Size::default();
    };
    measure_styled_rows(&wrap_styled(&styled_spans(spans), c.max_width, *wrap), c)
}

pub(crate) fn paint_spans(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let WidgetDescription::Spans { spans, wrap, .. } = &inst.last_desc else {
        return;
    };
    paint_styled_rows(
        &wrap_styled(&styled_spans(spans), rect.width, *wrap),
        rect,
        out,
    );
}

pub(crate) fn measure_styled_rows(rows: &[Cow<'_, [StyledChar]>], c: Constraints) -> Size {
    let row_width = |row: &Cow<'_, [StyledChar]>| row.iter().map(|c| char_width(c.ch)).sum();
    let width: usize = rows.iter().map(row_width).max().unwrap_or(0);
    c.constrain(Size {
        width: width as u16,
        height: rows.len() as u16,
    })
}

pub(crate) fn paint_styled_rows(rows: &[Cow<'_, [StyledChar]>], rect: Rect, out: &mut FrameBuffer) {
    for (row, text) in rect.rows().zip(rows) {
        if out.rows().contains(&row.into()) {
            out.write(row, rect.cols(), text.iter().cloned());
        }
    }
}
