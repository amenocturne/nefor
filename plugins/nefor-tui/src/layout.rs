//! Sizes and places.
//!
//! A view is laid out in two steps. First each widget is asked how large it is within the
//! [`Limits`] of the one around it. Then each is given a [`Rect`] to draw itself in, and
//! doesn't draw past the columns of it.

use std::ops::Range;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Size {
    pub(crate) width: usize,
    pub(crate) height: usize,
}

impl Size {
    pub(crate) fn min(self, other: Self) -> Self {
        Self {
            width: self.width.min(other.width),
            height: self.height.min(other.height),
        }
    }

    pub(crate) fn max(self, other: Self) -> Self {
        Self {
            width: self.width.max(other.width),
            height: self.height.max(other.height),
        }
    }

    pub(crate) fn plus(self, other: Self) -> Self {
        Self {
            width: self.width.saturating_add(other.width),
            height: self.height.saturating_add(other.height),
        }
    }

    pub(crate) fn minus(self, other: Self) -> Self {
        Self {
            width: self.width.saturating_sub(other.width),
            height: self.height.saturating_sub(other.height),
        }
    }
}

/// The sizes a widget may choose from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    pub(crate) min: Size,
    pub(crate) max: Size,
}

impl Limits {
    pub(crate) fn up_to(max: Size) -> Self {
        let min = Size::default();
        Self { min, max }
    }

    pub(crate) fn nearest(&self, size: Size) -> Size {
        size.max(self.min).min(self.max)
    }
}

/// A rectangle of the screen, or of what a list shows a part of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) row: usize,
    pub(crate) col: usize,
    pub(crate) size: Size,
}

impl Rect {
    pub(crate) fn whole(size: Size) -> Self {
        let (row, col) = (0, 0);
        Self { row, col, size }
    }

    /// The part of it that `size` takes, `row` and `col` from its corner.
    pub(crate) fn part(&self, row: usize, col: usize, size: Size) -> Self {
        let left = self.size.minus(Size {
            width: col,
            height: row,
        });
        Self {
            row: self.row.saturating_add(row),
            col: self.col.saturating_add(col),
            size: size.min(left),
        }
    }

    pub(crate) fn rows(&self) -> Range<usize> {
        self.row..self.row.saturating_add(self.size.height)
    }

    pub(crate) fn cols(&self) -> Range<usize> {
        self.col..self.col.saturating_add(self.size.width)
    }

    pub(crate) fn contains(&self, (x, y): (usize, usize)) -> bool {
        self.cols().contains(&x) && self.rows().contains(&y)
    }
}
