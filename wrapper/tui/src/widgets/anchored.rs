//! A widget held in the middle or in a corner of all the space there is, such as a popup.

use serde::Deserialize;

use crate::frame::Frame;
use crate::layout::{Limits, Rect, Size};
use crate::widget::Node;

#[derive(Debug, Deserialize)]
pub(crate) struct Anchored {
    #[serde(default)]
    anchor: Anchor,
    /// Without these, the child is as large as it needs.
    width: Option<Length>,
    height: Option<Length>,
    /// Keep a percentage-sized overlay readable as the screen shrinks.
    #[serde(default)]
    min_width: usize,
    #[serde(default)]
    min_height: usize,
    pub(crate) child: Box<Node>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Anchor {
    #[default]
    Center,
    TopRight,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Length {
    Cells(usize),
    /// Of the space there is.
    Percent(usize),
}

impl Length {
    fn of(self, available: usize, minimum: usize) -> usize {
        let wanted = match self {
            Self::Cells(cells) => cells,
            Self::Percent(percent) => available * percent.min(100) / 100,
        };
        wanted.max(minimum).min(available)
    }
}

impl Anchored {
    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        let width = self
            .width
            .map(|width| width.of(limits.max.width, self.min_width));
        let height = self
            .height
            .map(|height| height.of(limits.max.height, self.min_height));
        self.child.lay_out(Limits {
            min: Size {
                width: width.unwrap_or(0),
                height: height.unwrap_or(0),
            },
            max: Size {
                width: width.unwrap_or(limits.max.width),
                height: height.unwrap_or(limits.max.height),
            },
        });
        limits.max
    }

    pub(crate) fn draw(&mut self, rect: Rect, out: &mut Frame) {
        let free = rect.size.minus(self.child.size);
        let (row, col) = match self.anchor {
            Anchor::Center => (free.height / 2, free.width / 2),
            Anchor::TopRight => (0, free.width),
        };
        self.child.draw(rect.part(row, col, self.child.size), out);
    }
}
