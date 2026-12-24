//! Containers that only bound or place their children: stack, constrained,
//! align and anchored.

use crate::desc::{Alignment, Dimension};
use crate::instance::WidgetInstance;
use crate::layout::{layout, Constraints, Rect, Size};

pub(crate) fn layout_stack(children: &mut [WidgetInstance], c: Constraints) -> Size {
    let sizes = children
        .iter_mut()
        .map(|child| layout(child, Constraints::up_to(c.max)));
    c.constrain(sizes.fold(Size::default(), Size::max))
}

pub(crate) fn layout_constrained(
    own: Constraints,
    child: &mut WidgetInstance,
    c: Constraints,
) -> Size {
    let min = own.min.max(c.min);
    let max = own.max.min(c.max);
    // The view may ask for more than there is.
    let inner = Constraints {
        min: min.min(max),
        max: max.max(min),
    };
    c.constrain(layout(child, inner))
}

pub(crate) fn layout_anchored(
    width: Dimension,
    height: Dimension,
    child: &mut WidgetInstance,
    c: Constraints,
) -> Size {
    let (min_width, max_width) = range(width, c.max.width);
    let (min_height, max_height) = range(height, c.max.height);
    let min = Size {
        width: min_width,
        height: min_height,
    };
    let max = Size {
        width: max_width,
        height: max_height,
    };
    layout(child, Constraints { min, max });
    c.max
}

fn range(dimension: Dimension, available: u16) -> (u16, u16) {
    let fixed = match dimension {
        Dimension::Intrinsic => return (0, available),
        Dimension::Cells(cells) => cells.min(available),
        Dimension::Percent(percent) => (u32::from(available) * u32::from(percent) / 100) as u16,
    };
    (fixed, fixed)
}

/// Where in `rect` a child goes, moved by columns and rows but not out of it.
pub(crate) fn place(alignment: Alignment, offset: (i16, i16), child: Size, rect: Rect) -> Rect {
    use Alignment as A;
    let child = child.min(rect.size());
    let free = rect.size().minus(child);
    let row = match alignment {
        A::TopLeft | A::Top | A::TopRight => 0,
        A::Left | A::Center | A::Right => free.height / 2,
        A::BottomLeft | A::Bottom | A::BottomRight => free.height,
    };
    let col = match alignment {
        A::TopLeft | A::Left | A::BottomLeft => 0,
        A::Top | A::Center | A::Bottom => free.width / 2,
        A::TopRight | A::Right | A::BottomRight => free.width,
    };
    rect.part(
        row.saturating_add_signed(offset.1).min(free.height),
        col.saturating_add_signed(offset.0).min(free.width),
        child,
    )
}
