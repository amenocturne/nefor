//! Sizes and places the widgets of a view, and has each draw itself.
//!
//! 1. **Measure** ([`layout`]): a parent passes [`Constraints`] to a child and
//!    the child returns the [`Size`] it takes within them. The child keeps it
//!    for when it is drawn.
//! 2. **Draw** ([`paint`]): a parent gives each child its [`Rect`]. No widget
//!    draws past the columns it was given.

use std::ops::Range;

use crate::desc::{WidgetDescription, WrapMode};
use crate::frame::{styled_spans, FrameBuffer};
use crate::instance::{InstanceState, WidgetInstance};
use crate::widgets::flex::{layout_flex, paint_flex, Axis};
use crate::widgets::placement::{layout_anchored, layout_constrained, layout_stack, place};
use crate::widgets::scrollable::{layout_scrollable, paint_scrollable};
use crate::widgets::text_input::draw::{layout_text_input, paint_text_input, Lines};
use crate::widgets::{fill, markdown, text};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Size {
    pub(crate) width: u16,
    pub(crate) height: u16,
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

/// The sizes a parent lets its child choose from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Constraints {
    pub(crate) min: Size,
    pub(crate) max: Size,
}

impl Constraints {
    pub(crate) fn up_to(max: Size) -> Self {
        let min = Size::default();
        Self { min, max }
    }

    pub(crate) fn constrain(&self, size: Size) -> Size {
        size.max(self.min).min(self.max)
    }
}

/// A rectangle of the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) row: u16,
    pub(crate) col: u16,
    pub(crate) width: u16,
    pub(crate) height: u16,
}

impl Rect {
    /// All of a frame of this size.
    pub(crate) fn whole(size: Size) -> Self {
        Self {
            row: 0,
            col: 0,
            width: size.width,
            height: size.height,
        }
    }

    /// The part of it that `size` takes, `row` and `col` from its corner.
    pub(crate) fn part(&self, row: u16, col: u16, size: Size) -> Self {
        Self {
            row: self.row.saturating_add(row),
            col: self.col.saturating_add(col),
            width: size.width.min(self.width.saturating_sub(col)),
            height: size.height.min(self.height.saturating_sub(row)),
        }
    }

    pub(crate) fn size(&self) -> Size {
        Size {
            width: self.width,
            height: self.height,
        }
    }

    pub(crate) fn rows(&self) -> Range<u16> {
        self.row..self.row.saturating_add(self.height)
    }

    pub(crate) fn cols(&self) -> Range<u16> {
        self.col..self.col.saturating_add(self.width)
    }
}

/// The size `inst` takes within `c`.
pub(crate) fn layout(inst: &mut WidgetInstance, c: Constraints) -> Size {
    let mut known = inst.text_sizes.iter().flatten();
    if let Some((_, size)) = known.find(|(known, _)| *known == c) {
        inst.size = *size;
        return inst.size;
    }
    use InstanceState as S;
    use WidgetDescription as W;
    let size = match (&inst.desc, &mut inst.state, &mut inst.children[..]) {
        (W::Text { content, wrap, .. }, ..) => text::measure(content, *wrap, c),
        (W::Spans { spans, wrap, .. }, ..) => text::measure_styled(&styled_spans(spans), *wrap, c),
        (
            W::Markdown {
                source,
                theme,
                wrap,
                ..
            },
            ..,
        ) => {
            let chars = markdown::render(source, theme.as_ref(), c.max.width.into());
            text::measure_styled(&chars, *wrap, c)
        }
        (W::Animation { frames, .. }, S::Animation(state), _) => {
            text::measure_styled(&state.shown(frames), WrapMode::None, c)
        }
        (W::Column { gap, .. }, _, children) => layout_flex(Axis::Vertical, *gap, children, c),
        (W::Row { gap, .. }, _, children) => layout_flex(Axis::Horizontal, *gap, children, c),
        (W::Expanded { .. }, _, [child]) => layout(child, c),
        (W::Kept | W::Spacer { .. }, ..) => c.min,
        (W::Fill { .. }, ..) => c.max,
        (
            W::Padding {
                top,
                right,
                bottom,
                left,
                ..
            },
            _,
            [child],
        ) => {
            let around = Size {
                width: left.saturating_add(*right),
                height: top.saturating_add(*bottom),
            };
            let inside = Constraints {
                min: c.min.minus(around),
                max: c.max.minus(around),
            };
            c.constrain(layout(child, inside).plus(around))
        }
        (W::Stack { .. }, _, children) => layout_stack(children, c),
        (
            W::Constrained {
                min_width,
                max_width,
                min_height,
                max_height,
                ..
            },
            _,
            [child],
        ) => {
            let min = Size {
                width: min_width.unwrap_or(0),
                height: min_height.unwrap_or(0),
            };
            let max = Size {
                width: max_width.unwrap_or(u16::MAX),
                height: max_height.unwrap_or(u16::MAX),
            };
            layout_constrained(Constraints { min, max }, child, c)
        }
        (W::Align { .. }, _, [child]) => {
            layout(child, Constraints::up_to(c.max));
            c.max
        }
        (W::Anchored { width, height, .. }, _, [child]) => {
            layout_anchored(*width, *height, child, c)
        }
        (
            W::TextInput {
                min_lines,
                max_lines,
                ..
            },
            S::TextInput(state),
            _,
        ) => {
            let (min, max) = (*min_lines, *max_lines);
            layout_text_input(state, Lines { min, max }, c)
        }
        (W::Scrollable { scrollbar, .. }, S::Scrollable(state), [child]) => {
            layout_scrollable(*scrollbar, state, child, c)
        }
        // Every widget is mounted with its state and its children.
        (
            W::Animation { .. }
            | W::TextInput { .. }
            | W::Expanded { .. }
            | W::Padding { .. }
            | W::Constrained { .. }
            | W::Align { .. }
            | W::Anchored { .. }
            | W::Scrollable { .. },
            ..,
        ) => c.min,
    };
    if let W::Text { .. } | W::Spans { .. } | W::Markdown { .. } = inst.desc {
        inst.text_sizes = [Some((c, size)), inst.text_sizes[0]];
    }
    inst.size = size;
    size
}

/// Have `inst` draw itself in `rect`, after [`layout`] has measured it.
pub(crate) fn paint(inst: &mut WidgetInstance, rect: Rect, out: &mut FrameBuffer) {
    let shown = out.rows();
    let rows = usize::from(rect.row)..usize::from(rect.row) + usize::from(rect.height);
    if rect.width == 0 || rows.is_empty() || rows.end <= shown.start || rows.start >= shown.end {
        inst.painted = None;
        return;
    }
    inst.painted = Some(rect);
    use InstanceState as S;
    use WidgetDescription as W;
    match (&inst.desc, &mut inst.state, &mut inst.children[..]) {
        (
            W::Text {
                content,
                style,
                wrap,
                ..
            },
            ..,
        ) => text::paint(content, style.unwrap_or_default(), *wrap, rect, out),
        (W::Spans { spans, wrap, .. }, ..) => {
            text::paint_styled(&styled_spans(spans), *wrap, rect, out);
        }
        (
            W::Markdown {
                source,
                theme,
                wrap,
                ..
            },
            ..,
        ) => {
            let chars = markdown::render(source, theme.as_ref(), rect.width.into());
            text::paint_styled(&chars, *wrap, rect, out);
        }
        (W::Animation { frames, .. }, S::Animation(state), _) => {
            text::paint_styled(&state.shown(frames), WrapMode::None, rect, out);
        }
        (W::Column { gap, .. }, _, children) => {
            paint_flex(Axis::Vertical, *gap, children, rect, out)
        }
        (W::Row { gap, .. }, _, children) => {
            paint_flex(Axis::Horizontal, *gap, children, rect, out)
        }
        (W::Fill { char, style, .. }, ..) => {
            fill::paint(char, style.unwrap_or_default(), rect, out);
        }
        (
            W::Padding {
                top,
                right,
                bottom,
                left,
                ..
            },
            _,
            [child],
        ) => {
            let around = Size {
                width: left.saturating_add(*right),
                height: top.saturating_add(*bottom),
            };
            paint(
                child,
                rect.part(*top, *left, rect.size().minus(around)),
                out,
            );
        }
        // Where children overlap, the later one is on top.
        (W::Stack { .. } | W::Expanded { .. } | W::Constrained { .. }, _, children) => {
            for child in children {
                paint(child, rect.part(0, 0, child.size), out);
            }
        }
        (W::Align { alignment, .. }, _, [child]) => {
            paint(child, place(*alignment, (0, 0), child.size, rect), out);
        }
        (
            W::Anchored {
                anchor,
                offset_x,
                offset_y,
                ..
            },
            _,
            [child],
        ) => {
            let offset = (*offset_x, *offset_y);
            paint(child, place(*anchor, offset, child.size, rect), out);
        }
        (
            W::TextInput {
                min_lines,
                max_lines,
                focused,
                placeholder,
                style,
                ..
            },
            S::TextInput(state),
            _,
        ) => {
            let (min, max) = (*min_lines, *max_lines);
            let shows = (*focused, placeholder.as_deref());
            let style = style.unwrap_or_default();
            paint_text_input(state, Lines { min, max }, shows, style, rect, out);
        }
        (
            W::Scrollable {
                scrollbar,
                stick_to,
                style,
                ..
            },
            S::Scrollable(state),
            [child],
        ) => {
            let looks = (*scrollbar, *stick_to, style.unwrap_or_default());
            paint_scrollable(looks, state, child, rect, out);
        }
        (
            W::Kept
            | W::Spacer { .. }
            | W::Animation { .. }
            | W::TextInput { .. }
            | W::Padding { .. }
            | W::Align { .. }
            | W::Anchored { .. }
            | W::Scrollable { .. },
            ..,
        ) => {}
    }
}
