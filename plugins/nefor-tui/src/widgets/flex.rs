//! Rows and columns, and how their children share the space.
//!
//! The *main* axis is the one the children follow each other on, the *cross*
//! axis the other one: height and width of a column.

use crate::desc::{FlexFit, WidgetDescription};
use crate::frame::FrameBuffer;
use crate::instance::WidgetInstance;
use crate::layout::{layout, paint, Constraints, Rect, Size};

#[derive(Clone, Copy)]
pub(crate) enum Axis {
    Horizontal,
    Vertical,
}

impl Axis {
    fn main(self, size: Size) -> u16 {
        match self {
            Self::Horizontal => size.width,
            Self::Vertical => size.height,
        }
    }

    fn cross(self, size: Size) -> u16 {
        match self {
            Self::Horizontal => size.height,
            Self::Vertical => size.width,
        }
    }

    fn size(self, main: u16, cross: u16) -> Size {
        let (width, height) = match self {
            Self::Horizontal => (main, cross),
            Self::Vertical => (cross, main),
        };
        Size { width, height }
    }

    /// Constraints by the least and the most of each axis.
    fn constraints(self, main: (u16, u16), cross: (u16, u16)) -> Constraints {
        Constraints {
            min: self.size(main.0, cross.0),
            max: self.size(main.1, cross.1),
        }
    }
}

/// Children without a share take what they need, one after the other; the
/// others divide what is left. The size across is that of the largest child.
/// A rule or border has none of its own and is stretched to it.
pub(crate) fn layout_flex(
    axis: Axis,
    gap: u16,
    children: &mut [WidgetInstance],
    c: Constraints,
) -> Size {
    if children.is_empty() {
        return c.min;
    }
    let cross_max = axis.cross(c.max);
    let gaps = gap.saturating_mul((children.len() - 1) as u16);
    let mut left = axis.main(c.max).saturating_sub(gaps);

    // What each child may take on the main axis.
    let mut mains = vec![(0, 0); children.len()];
    for (child, main) in children.iter_mut().zip(&mut mains) {
        if share(child) == 0 {
            *main = (0, left);
            let size = layout(child, axis.constraints(*main, (0, cross_max)));
            left = left.saturating_sub(axis.main(size));
        }
    }

    let shares: u32 = children.iter().map(|child| u32::from(share(child))).sum();
    let mut sharing = children.iter().filter(|child| share(child) > 0).count();
    let mut undivided = left;
    for (child, main) in children.iter_mut().zip(&mut mains) {
        let share = u32::from(share(child));
        if share > 0 {
            sharing -= 1;
            // The last child also gets what can't be divided evenly.
            let size = match sharing {
                0 => undivided,
                _ => (u32::from(left) * share / shares) as u16,
            };
            undivided -= size;
            *main = (size, size);
            let least = if is_loose(child) { 0 } else { size };
            layout(child, axis.constraints((least, size), (0, cross_max)));
        }
    }

    let own = children.iter().filter(|child| !stretches(child));
    let cross = own.map(|child| axis.cross(child.size)).max();
    let cross = cross
        .unwrap_or(cross_max)
        .clamp(axis.cross(c.min), cross_max);
    for (child, main) in children.iter_mut().zip(mains) {
        if stretches(child) {
            layout(child, axis.constraints(main, (cross, cross)));
        }
    }

    let mains = children.iter().map(|child| axis.main(child.size));
    c.constrain(axis.size(mains.fold(gaps, u16::saturating_add), cross))
}

pub(crate) fn paint_flex(
    axis: Axis,
    gap: u16,
    children: &mut [WidgetInstance],
    rect: Rect,
    out: &mut FrameBuffer,
) {
    let cross = axis.cross(rect.size());
    let mut start = 0;
    for child in children {
        let main = axis.main(child.size);
        // A child that takes nothing has no gap after it either.
        if main == 0 {
            continue;
        }
        let (row, col) = match axis {
            Axis::Horizontal => (0, start),
            Axis::Vertical => (start, 0),
        };
        paint(child, rect.part(row, col, axis.size(main, cross)), out);
        start = start.saturating_add(main).saturating_add(gap);
    }
}

/// How much of the space that is left a child asks for, by weight.
fn share(child: &WidgetInstance) -> u16 {
    match child.desc {
        WidgetDescription::Expanded { flex, .. } | WidgetDescription::Spacer { flex, .. } => flex,
        _ => 0,
    }
}

fn is_loose(child: &WidgetInstance) -> bool {
    let fit = match child.desc {
        WidgetDescription::Expanded { fit, .. } => fit,
        _ => FlexFit::Tight,
    };
    fit == FlexFit::Loose
}

/// Whether a child is a rule or border, or only wraps one.
fn stretches(child: &WidgetInstance) -> bool {
    match child.desc {
        WidgetDescription::Fill { .. } => true,
        WidgetDescription::Expanded { .. }
        | WidgetDescription::Padding { .. }
        | WidgetDescription::Constrained { .. } => child.children.iter().all(stretches),
        _ => false,
    }
}
