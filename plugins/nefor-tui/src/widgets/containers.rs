//! Widgets that give room to others, limit them, or put them over each other.

use serde::Deserialize;

use crate::frame::Frame;
use crate::layout::{Limits, Rect, Size};
use crate::widget::Node;

/// Empty rows and columns around its child.
#[derive(Debug, Deserialize)]
pub(crate) struct Padding {
    #[serde(default)]
    top: usize,
    #[serde(default)]
    right: usize,
    #[serde(default)]
    bottom: usize,
    #[serde(default)]
    left: usize,
    pub(crate) child: Box<Node>,
}

/// Bounds the size of its child.
#[derive(Debug, Deserialize)]
pub(crate) struct Constrained {
    #[serde(default)]
    min_width: usize,
    max_width: Option<usize>,
    /// Also leave room for siblings when the available width shrinks.
    max_width_percent: Option<usize>,
    max_height: Option<usize>,
    pub(crate) child: Box<Node>,
}

/// Children in the same place, each over the ones before it.
#[derive(Debug, Deserialize)]
pub(crate) struct Stack {
    pub(crate) children: Vec<Node>,
}

impl Padding {
    fn around(&self) -> Size {
        Size {
            width: self.left.saturating_add(self.right),
            height: self.top.saturating_add(self.bottom),
        }
    }

    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        let around = self.around();
        let inside = self.child.lay_out(Limits {
            min: limits.min.minus(around),
            max: limits.max.minus(around),
        });
        limits.nearest(inside.plus(around))
    }

    pub(crate) fn draw(&mut self, rect: Rect, out: &mut Frame) {
        let inside = rect.size.minus(self.around());
        self.child.draw(rect.part(self.top, self.left, inside), out);
    }
}

impl Constrained {
    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        let available = self.max_width_percent.map_or(limits.max.width, |percent| {
            limits.max.width * percent.min(100) / 100
        });
        let max = limits.max.min(Size {
            width: available.min(self.max_width.unwrap_or(usize::MAX)),
            height: self.max_height.unwrap_or(usize::MAX),
        });
        // The view may ask for more than there is.
        let min = limits.min.max(Size {
            width: self.min_width,
            height: 0,
        });
        let inside = Limits {
            min: min.min(max),
            max: max.max(min),
        };
        limits.nearest(self.child.lay_out(inside))
    }
}

impl Stack {
    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        let own = Limits::up_to(limits.max);
        let sizes = self.children.iter_mut().map(|child| child.lay_out(own));
        limits.nearest(sizes.fold(Size::default(), Size::max))
    }

    pub(crate) fn draw(&mut self, rect: Rect, out: &mut Frame) {
        for child in &mut self.children {
            child.draw_in_corner(rect, out);
        }
    }
}
