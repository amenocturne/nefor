//! Columns and rows, and how their children share the space.

use serde::Deserialize;

use crate::frame::Frame;
use crate::layout::{Limits, Rect, Size};
use crate::widget::{Node, Widget};

#[derive(Debug, Deserialize)]
pub(crate) struct Column {
    pub(crate) key: Option<String>,
    pub(crate) children: Vec<Node>,
    /// Empty rows between two children.
    #[serde(default)]
    gap: usize,
    /// Whether a drag with the mouse selects its text. Needs a `key`.
    #[serde(default)]
    pub(crate) selectable: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Row {
    pub(crate) children: Vec<Node>,
    #[serde(default)]
    gap: usize,
}

/// In a row or column, takes a share of the space the others leave.
#[derive(Debug, Deserialize)]
pub(crate) struct Expanded {
    /// How large the share is, compared to those of others.
    #[serde(default = "one")]
    flex: usize,
    /// Take only what the child needs of the share.
    #[serde(default)]
    loose: bool,
    pub(crate) child: Box<Node>,
}

fn one() -> usize {
    1
}

impl Column {
    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        lay_out(Direction::Down, self.gap, &mut self.children, limits)
    }

    pub(crate) fn draw(&mut self, rect: Rect, out: &mut Frame) {
        draw(Direction::Down, self.gap, &mut self.children, rect, out);
    }
}

impl Row {
    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        lay_out(Direction::Right, self.gap, &mut self.children, limits)
    }

    pub(crate) fn draw(&mut self, rect: Rect, out: &mut Frame) {
        draw(Direction::Right, self.gap, &mut self.children, rect, out);
    }
}

/// Where the next child is. Sizes in this direction are called lengths here, and those in the
/// other one breadths.
#[derive(Clone, Copy)]
enum Direction {
    Right,
    Down,
}

impl Direction {
    fn length(self, size: Size) -> usize {
        match self {
            Self::Right => size.width,
            Self::Down => size.height,
        }
    }

    fn breadth(self, size: Size) -> usize {
        match self {
            Self::Right => size.height,
            Self::Down => size.width,
        }
    }

    fn size(self, length: usize, breadth: usize) -> Size {
        let (width, height) = match self {
            Self::Right => (length, breadth),
            Self::Down => (breadth, length),
        };
        Size { width, height }
    }
}

/// Children without a share take what they need, one after the other; the others divide what
/// is left. The breadth is that of the broadest child.
fn lay_out(direction: Direction, gap: usize, children: &mut [Node], limits: Limits) -> Size {
    if children.is_empty() {
        return limits.min;
    }
    let max_breadth = direction.breadth(limits.max);
    let gaps = gap * (children.len() - 1);
    let mut left = direction.length(limits.max).saturating_sub(gaps);

    for child in children.iter_mut().filter(|child| share(child) == 0) {
        let size = child.lay_out(Limits::up_to(direction.size(left, max_breadth)));
        left = left.saturating_sub(direction.length(size));
    }

    let mut undivided = left;
    let mut shares: usize = children.iter().map(share).sum();
    let all_shares = shares;
    for child in children.iter_mut().filter(|child| share(child) > 0) {
        let share = share(child);
        shares -= share;
        // The last child also gets what can't be divided evenly.
        let length = match shares {
            0 => undivided,
            _ => left * share / all_shares,
        };
        undivided -= length;
        let least = if is_loose(child) { 0 } else { length };
        child.lay_out(Limits {
            min: direction.size(least, 0),
            max: direction.size(length, max_breadth),
        });
    }

    // A rule or border has no breadth of its own and gets that of the others.
    let own = children.iter().filter(|child| !is_rule(child));
    let breadth = own.map(|child| direction.breadth(child.size)).max();
    let breadth = breadth
        .unwrap_or(max_breadth)
        .clamp(direction.breadth(limits.min), max_breadth);
    for child in children.iter_mut().filter(|child| is_rule(child)) {
        let size = direction.size(direction.length(child.size), breadth);
        child.lay_out(Limits {
            min: size,
            max: size,
        });
    }

    let lengths = children.iter().map(|child| direction.length(child.size));
    limits.nearest(direction.size(lengths.fold(gaps, usize::saturating_add), breadth))
}

fn draw(direction: Direction, gap: usize, children: &mut [Node], rect: Rect, out: &mut Frame) {
    let mut start = 0;
    for child in children {
        let length = direction.length(child.size);
        // A child that takes nothing has no gap after it either.
        if length == 0 {
            continue;
        }
        let (row, col) = match direction {
            Direction::Right => (0, start),
            Direction::Down => (start, 0),
        };
        let size = direction.size(length, direction.breadth(rect.size));
        child.draw(rect.part(row, col, size), out);
        start = start.saturating_add(length).saturating_add(gap);
    }
}

fn share(child: &Node) -> usize {
    match &child.widget {
        Widget::Expanded(expanded) => expanded.flex,
        _ => 0,
    }
}

fn is_loose(child: &Node) -> bool {
    matches!(&child.widget, Widget::Expanded(expanded) if expanded.loose)
}

/// Whether a child is a rule or border, or only bounds one.
fn is_rule(child: &Node) -> bool {
    match &child.widget {
        Widget::Fill(_) => true,
        Widget::Expanded(expanded) => is_rule(&expanded.child),
        Widget::Constrained(constrained) => is_rule(&constrained.child),
        _ => false,
    }
}
