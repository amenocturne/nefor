//! One character repeated over the whole rectangle: rules and borders.

use crate::desc::WidgetDescription;
use crate::frame::{styled, text_width, FrameBuffer};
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

/// A character that doesn't fit into the last column is not drawn there.
pub(crate) fn paint_fill(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let WidgetDescription::Fill { char, style, .. } = &inst.last_desc else {
        return;
    };
    if text_width(char) == 0 {
        return;
    }
    let unit: Vec<_> = styled(char, style.unwrap_or_default()).collect();
    for row in rect.rows() {
        out.write(row, rect.cols(), unit.iter().cycle().cloned());
    }
}
