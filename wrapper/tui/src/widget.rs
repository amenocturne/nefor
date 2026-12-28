//! A view as a tree of widgets: what the config says of them, and what the terminal keeps of
//! each from one view to the next.

use std::mem::{discriminant, replace};

use serde::Deserialize;

use crate::frame::Frame;
use crate::layout::{Limits, Rect, Size};
use crate::widgets::anchored::Anchored;
use crate::widgets::containers::{Constrained, Padding, Stack};
use crate::widgets::flex::{Column, Expanded, Row};
use crate::widgets::markdown::Markdown;
use crate::widgets::scrollable::Scrollable;
use crate::widgets::text::{Fill, Spans, Text};
use crate::widgets::text_input::TextInput;

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Widget {
    /// The widget that already is in this place, unchanged. A view that changes one row sends
    /// that row and keeps the rest.
    Kept,
    Text(Text),
    Spans(Spans),
    Markdown(Markdown),
    Fill(Fill),
    Column(Column),
    Row(Row),
    Expanded(Expanded),
    Padding(Padding),
    Constrained(Constrained),
    Stack(Stack),
    Anchored(Anchored),
    Scrollable(Scrollable),
    TextInput(TextInput),
}

/// A widget in its place in the tree.
#[derive(Debug, Deserialize)]
#[serde(from = "Widget")]
pub(crate) struct Node {
    pub(crate) widget: Widget,
    /// The size it chose when it was last laid out.
    pub(crate) size: Size,
    /// Where it was drawn, unless there was no place for it. What is in a list has a place
    /// among all rows of the list.
    pub(crate) place: Option<Rect>,
}

impl From<Widget> for Node {
    fn from(widget: Widget) -> Self {
        Self {
            widget,
            size: Size::default(),
            place: None,
        }
    }
}

impl Node {
    /// The name the config gave it.
    pub(crate) fn key(&self) -> Option<&str> {
        match &self.widget {
            Widget::Text(text) => text.key.as_deref(),
            Widget::Markdown(markdown) => markdown.key.as_deref(),
            Widget::Column(column) => column.key.as_deref(),
            Widget::Scrollable(list) => Some(&list.key),
            Widget::TextInput(input) => Some(&input.key),
            _ => None,
        }
    }

    fn children(&mut self) -> &mut [Self] {
        match &mut self.widget {
            Widget::Kept
            | Widget::Text(_)
            | Widget::Spans(_)
            | Widget::Markdown(_)
            | Widget::Fill(_)
            | Widget::TextInput(_) => &mut [],
            Widget::Column(column) => &mut column.children,
            Widget::Row(row) => &mut row.children,
            Widget::Stack(stack) => &mut stack.children,
            Widget::Expanded(expanded) => std::slice::from_mut(&mut expanded.child),
            Widget::Padding(padding) => std::slice::from_mut(&mut padding.child),
            Widget::Constrained(constrained) => std::slice::from_mut(&mut constrained.child),
            Widget::Anchored(anchored) => std::slice::from_mut(&mut anchored.child),
            Widget::Scrollable(list) => std::slice::from_mut(&mut list.child),
        }
    }

    // === From one view to the next ===

    /// Whether this is `other` in another view: it has the same kind and the same key, or none.
    fn is_same(&self, other: &Self) -> bool {
        let is_same_kind = discriminant(&self.widget) == discriminant(&other.widget);
        matches!(self.widget, Widget::Kept) || is_same_kind && self.key() == other.key()
    }

    /// Go on as `old`, the widget that was here: with its scroll position, or with what is
    /// typed in it. Another widget begins anew.
    pub(crate) fn go_on_as(&mut self, mut old: Self) {
        if !self.is_same(&old) {
            return;
        }
        if matches!(self.widget, Widget::Kept) {
            *self = old;
            return;
        }
        let children = old.children().iter_mut();
        let mut before: Vec<Option<Self>> = children
            .map(|child| Some(replace(child, Widget::Kept.into())))
            .collect();
        for (at, child) in self.children().iter_mut().enumerate() {
            let is_same = |old: &Option<Self>| old.as_ref().is_some_and(|old| child.is_same(old));
            // Few children move, so look in the same place first.
            let place = match before.get(at).is_some_and(is_same) {
                true => Some(at),
                false if child.key().is_some() => before.iter().position(is_same),
                false => None,
            };
            if let Some(old) = place.and_then(|place| before[place].take()) {
                child.go_on_as(old);
            }
        }
        match (&mut self.widget, old.widget) {
            (Widget::Text(new), Widget::Text(old)) => new.go_on_as(old),
            (Widget::Markdown(new), Widget::Markdown(old)) => new.go_on_as(old),
            (Widget::Scrollable(new), Widget::Scrollable(old)) => new.state = old.state,
            (Widget::TextInput(new), Widget::TextInput(old)) => new.state = old.state,
            _ => {}
        }
    }

    // === Finding a widget ===

    /// The first match in the order of the view.
    pub(crate) fn find(&mut self, matches: &impl Fn(&Self) -> bool) -> Option<&mut Self> {
        if matches(self) {
            return Some(self);
        }
        let mut children = self.children().iter_mut();
        children.find_map(|child| child.find(matches))
    }

    pub(crate) fn named(&mut self, key: &str) -> Option<&mut Self> {
        self.find(&|node| node.key() == Some(key))
    }

    /// The key of the innermost match that is drawn at a cell of the screen. Of widgets that
    /// overlap, it is the one on top. What is in a list is not looked at.
    pub(crate) fn key_at(
        &mut self,
        cell: (usize, usize),
        matches: &impl Fn(&Self) -> bool,
    ) -> Option<String> {
        if !self.place?.contains(cell) {
            return None;
        }
        let is_list = matches!(self.widget, Widget::Scrollable(_));
        let children = if is_list { &mut [] } else { self.children() };
        let mut children = children.iter_mut().rev();
        children
            .find_map(|child| child.key_at(cell, matches))
            .or_else(|| self.key().filter(|_| matches(self)).map(str::to_owned))
    }

    /// Whether keys go to it. If a view focuses several, the first gets them.
    pub(crate) fn is_focused(&self) -> bool {
        matches!(&self.widget, Widget::TextInput(input) if input.focused)
    }

    // === Drawing ===

    /// The size it takes within `limits`.
    pub(crate) fn lay_out(&mut self, limits: Limits) -> Size {
        self.place = None;
        self.size = match &mut self.widget {
            Widget::Kept => limits.min,
            Widget::Text(text) => text.lay_out(limits),
            Widget::Spans(spans) => spans.lay_out(limits),
            Widget::Markdown(markdown) => markdown.lay_out(limits),
            Widget::Fill(_) => limits.max,
            Widget::Column(column) => column.lay_out(limits),
            Widget::Row(row) => row.lay_out(limits),
            Widget::Expanded(expanded) => expanded.child.lay_out(limits),
            Widget::Padding(padding) => padding.lay_out(limits),
            Widget::Constrained(constrained) => constrained.lay_out(limits),
            Widget::Stack(stack) => stack.lay_out(limits),
            Widget::Anchored(anchored) => anchored.lay_out(limits),
            Widget::Scrollable(list) => list.lay_out(limits),
            Widget::TextInput(input) => input.lay_out(limits),
        };
        self.size
    }

    /// Draw it in `rect`, after [`Self::lay_out`].
    pub(crate) fn draw(&mut self, rect: Rect, out: &mut Frame) {
        let visible = out.row_numbers();
        let rows = rect.rows();
        if rect.size.width == 0 || rows.end <= visible.start || visible.end <= rows.start {
            return;
        }
        self.place = Some(rect);
        match &mut self.widget {
            Widget::Kept => {}
            Widget::Text(text) => text.draw(rect, out),
            Widget::Spans(spans) => spans.draw(rect, out),
            Widget::Markdown(markdown) => markdown.draw(rect, out),
            Widget::Fill(fill) => fill.draw(rect, out),
            Widget::Column(column) => column.draw(rect, out),
            Widget::Row(row) => row.draw(rect, out),
            Widget::Expanded(expanded) => expanded.child.draw_in_corner(rect, out),
            Widget::Padding(padding) => padding.draw(rect, out),
            Widget::Constrained(constrained) => constrained.child.draw_in_corner(rect, out),
            Widget::Stack(stack) => stack.draw(rect, out),
            Widget::Anchored(anchored) => anchored.draw(rect, out),
            Widget::Scrollable(list) => list.draw(rect, out),
            Widget::TextInput(input) => input.draw(rect, out),
        }
    }

    /// Draw it in its own size at the top left of `rect`.
    pub(crate) fn draw_in_corner(&mut self, rect: Rect, out: &mut Frame) {
        self.draw(rect.part(0, 0, self.size), out);
    }
}
