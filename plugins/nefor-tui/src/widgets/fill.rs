//! One character repeated over the whole rectangle: rules and borders.

use crate::desc::WidgetDescription;
use crate::frame::FrameBuffer;
use crate::frame::{string_width, write_run};
use crate::instance::WidgetInstance;
use crate::layout::{Constraints, Rect, Size};

pub(crate) fn layout_fill(_inst: &mut WidgetInstance, c: Constraints) -> Size {
    // Greedy: claim the parent's full max on both axes. The same shape
    // as a Flutter `Container` with no child but a decoration, or HTML
    // `width: 100%; height: 100%` inside a bounded parent.
    //
    // Inside a `row` / `column`, the parent's flex layout classifies
    // `Fill` as cross-greedy and re-measures with a tight cross
    // constraint after determining the row's cross from non-greedy
    // siblings (CSS `align-items: stretch`). So the bare-`max_height`
    // here is the unconstrained-parent path; inside a flex parent the
    // tight constraint funnels through `c.constrain` and produces
    // `row_cross × main_allotment`.
    c.constrain(Size {
        width: c.max_width,
        height: c.max_height,
    })
}

pub(crate) fn paint_fill(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let (ch, style) = match &inst.last_desc {
        WidgetDescription::Fill { char, style, .. } => (char.as_str(), style.unwrap_or_default()),
        _ => return,
    };
    if ch.is_empty() || rect.width == 0 || rect.height == 0 {
        return;
    }
    // Pre-build one row's worth of repeats so `write_run` is called
    // once per row instead of once per cell. The desc parser rejects
    // empty strings; multi-grapheme inputs paint the literal sequence
    // every column. Zero-width inputs (e.g. lone ZWJ) get clamped to a
    // 1-cell stride so the loop terminates.
    let unit_width = string_width(ch).max(1);
    let total_width = rect.width as usize;
    let repeats = total_width / unit_width;
    let mut row_text = String::with_capacity(repeats * ch.len() + ch.len());
    for _ in 0..repeats {
        row_text.push_str(ch);
    }
    // Tail: emit one more unit if there are leftover columns; the
    // per-cell width-clamp inside `write_run` drops any overhang so a
    // 2-col char in a 1-col tail isn't half-painted.
    if !total_width.is_multiple_of(unit_width) {
        row_text.push_str(ch);
    }
    for row_off in 0..rect.height {
        let row = rect.row.saturating_add(row_off);
        write_run(out, row, rect.col, &row_text, &style);
    }
}
