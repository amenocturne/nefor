//! Markdown text: the size and the drawing of what [`crate::markdown`] makes of it.

use crate::desc::{WidgetDescription, WrapMode};
use crate::frame::FrameBuffer;
use crate::frame::StyledChar;
use crate::instance::WidgetInstance;
use crate::layout::{Constraints, Rect, Size};
use crate::widgets::text::{measure_styled_rows, paint_styled_rows};
use crate::wrap::wrap_styled;

pub(crate) fn layout_markdown(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let chars = render_markdown_chars(inst, c.max_width);
    let wrap = match &inst.last_desc {
        WidgetDescription::Markdown { wrap, .. } => *wrap,
        _ => WrapMode::Word,
    };
    let rows = wrap_styled(&chars, c.max_width, wrap);
    measure_styled_rows(&rows, c)
}

pub(crate) fn paint_markdown(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let chars = render_markdown_chars(inst, rect.width);
    let wrap = match &inst.last_desc {
        WidgetDescription::Markdown { wrap, .. } => *wrap,
        _ => WrapMode::Word,
    };
    let rows = wrap_styled(&chars, rect.width, wrap);
    paint_styled_rows(&rows, rect, out);
}

pub(crate) fn render_markdown_chars(
    inst: &WidgetInstance,
    available_width: u16,
) -> Vec<StyledChar> {
    match &inst.last_desc {
        WidgetDescription::Markdown { source, theme, .. } => {
            // 0 = unconstrained (loose constraints with no parent budget);
            // pass `None` so the table renderer falls back to natural widths
            // rather than collapsing every column to the floor.
            let aw = if available_width == 0 {
                None
            } else {
                Some(available_width as usize)
            };
            crate::markdown::render_to_styled_chars(source, theme.as_ref(), aw)
        }
        _ => Vec::new(),
    }
}
