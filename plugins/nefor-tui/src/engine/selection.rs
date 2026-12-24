//! Selecting text with the mouse: where a drag may start, what it covers, how
//! the list under it scrolls along, and the text that is copied.

use std::ops::Range;

use super::Engine;
use crate::desc::WidgetDescription;
use crate::find::{find_at, find_mut, find_visible, Visible};
use crate::frame::{letters_of, FrameBuffer, StyledChar};
use crate::instance::{InstanceState, WidgetInstance};
use crate::layout::{paint, Rect, Size};

/// The least time between two rows, while the pointer rests at the edge of a
/// list. A person can still follow it.
const SCROLL_INTERVAL_MS: u64 = 60;

/// A character in what a widget shows. In a list the row counts from the start
/// of its content, so that the place stays on its text when the list scrolls.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    row: u16,
    col: u16,
}

/// The left button is down on a widget that lets its text be selected.
pub(super) struct Selection {
    key: String,
    start: Place,
    end: Place,
    /// Where the pointer was dragged to. A click alone selects nothing.
    pointer: Option<(u16, u16)>,
    scrolling: Option<Scrolling>,
}

/// The pointer is at the edge of a list, which scrolls until it leaves.
#[derive(Clone, Copy)]
struct Scrolling {
    rows: i32,
    last_ms: u64,
}

impl Selection {
    fn first_and_last(&self) -> (Place, Place) {
        (self.start.min(self.end), self.start.max(self.end))
    }

    /// The columns it covers in a row: as in a text, all from the first place
    /// to the last one.
    fn columns(&self, row: u16, width: u16) -> Range<usize> {
        let (first, last) = self.first_and_last();
        if row < first.row || row > last.row {
            return 0..0;
        }
        let start = if row == first.row { first.col } else { 0 };
        let end = match row == last.row {
            true => width.min(last.col.saturating_add(1)),
            false => width,
        };
        usize::from(start.min(end))..usize::from(end)
    }

    fn widget_in<'a>(&self, root: &'a mut WidgetInstance) -> Option<&'a mut WidgetInstance> {
        find_mut(root, &|inst| inst.desc.user_key() == Some(&self.key))
    }

    fn visible_in<'a>(&self, root: &'a WidgetInstance) -> Option<(&'a WidgetInstance, Visible)> {
        find_visible(root, &|inst| inst.desc.user_key() == Some(&self.key))
    }

    /// Reverse the colors of what it covers.
    pub(super) fn draw(&self, root: &WidgetInstance, frame: &mut FrameBuffer) {
        if self.pointer.is_none() {
            return;
        }
        let Some((widget, Visible { rect, above })) = self.visible_in(root) else {
            return;
        };
        let above = scroll_y(widget).saturating_add(above);
        for (at, row) in (0..).zip(rect.rows()) {
            let columns = self.columns(above.saturating_add(at), rect.width);
            if columns.is_empty() {
                continue;
            }
            let shown = frame.line_mut(row);
            if let Some(line) = shown.and_then(|line| line.get_mut(rect.col.into()..)) {
                let columns = whole_letters(line, columns);
                for styled in &mut line[columns] {
                    styled.style.reverse = !styled.style.reverse;
                }
            }
        }
    }

    /// The text it covers. The widget is drawn anew for this, because the rows
    /// may no longer be on the screen.
    fn text(&self, widget: &mut WidgetInstance) -> Option<String> {
        let (first, last) = self.first_and_last();
        // While it is scrolled out of its list, it has only a size.
        let size = widget.painted.map_or(widget.size, |rect| rect.size());
        let content = content_size(widget, size);
        if content.width == 0 || content.height == 0 {
            return None;
        }
        let rows = first.row..content.height.min(last.row.saturating_add(1));
        let covered = Size {
            width: content.width,
            height: rows.len() as u16,
        };
        let mut frame = FrameBuffer::part(covered, first.row);
        let drawn = match widget.desc {
            WidgetDescription::Scrollable { .. } => widget.children.first_mut()?,
            _ => widget,
        };
        paint(drawn, Rect::whole(content), &mut frame);
        let rows = rows.zip(&frame.lines).map(|(row, line)| {
            let columns = self.columns(row, content.width);
            let mut text = String::new();
            let line = &line[whole_letters(line, columns)];
            letters_of(line).for_each(|(_, styled)| styled.copy(&mut text));
            text.trim_end_matches(' ').to_owned()
        });
        Some(rows.collect::<Vec<_>>().join("\n"))
    }
}

/// `columns` and the rest of the wide letters and joined emoji that they cut.
fn whole_letters(line: &[StyledChar], columns: Range<usize>) -> Range<usize> {
    let mut covered: Option<Range<usize>> = None;
    let mut start = None;
    for (taken, styled) in letters_of(line) {
        let first = start.unwrap_or(taken.start);
        start = styled.is_joined_to_next().then_some(first);
        if start.is_none() && first < columns.end && columns.start < taken.end {
            covered.get_or_insert(first..first).end = taken.end.min(line.len());
        }
    }
    covered.unwrap_or_default()
}

fn is_selectable(inst: &WidgetInstance) -> bool {
    use WidgetDescription as W;
    match inst.desc {
        W::Scrollable { selectable, .. }
        | W::Column { selectable, .. }
        | W::TextInput { selectable, .. } => selectable,
        _ => false,
    }
}

fn scroll_y(widget: &WidgetInstance) -> u16 {
    match &widget.state {
        InstanceState::Scrollable(state) => state.scroll_y,
        _ => 0,
    }
}

/// The size of what a widget of `size` shows, for a list that of its content.
fn content_size(widget: &WidgetInstance, size: Size) -> Size {
    match (&widget.desc, &widget.state) {
        (WidgetDescription::Scrollable { scrollbar, .. }, InstanceState::Scrollable(state)) => {
            Size {
                width: state.content_width(*scrollbar, size.width),
                height: state.content_height,
            }
        }
        _ => size,
    }
}

/// The place at a cell of the screen, or the nearest one that is in sight.
fn place_at(widget: &WidgetInstance, shown: Visible, (x, y): (u16, u16)) -> Place {
    let Visible { rect, above } = shown;
    let width = content_size(widget, rect.size()).width;
    let row = y.saturating_sub(rect.row).min(rect.height - 1);
    let above = scroll_y(widget).saturating_add(above);
    Place {
        row: above.saturating_add(row),
        col: x.saturating_sub(rect.col).min(width.saturating_sub(1)),
    }
}

impl Engine {
    pub(super) fn start_selection(&mut self, pointer: (u16, u16)) {
        self.needs_render |= self.selection.take().is_some();
        self.selection = self.root.as_ref().and_then(|root| {
            let start = Place { row: 0, col: 0 };
            let mut selection = Selection {
                key: find_at(root, pointer, &is_selectable)?
                    .desc
                    .user_key()?
                    .to_owned(),
                start,
                end: start,
                pointer: None,
                scrolling: None,
            };
            let (widget, shown) = selection.visible_in(root)?;
            selection.start = place_at(widget, shown, pointer);
            selection.end = selection.start;
            Some(selection)
        });
    }

    pub(super) fn drag_selection(&mut self, pointer: (u16, u16)) {
        let last_ms = self.now_ms();
        let (Some(selection), Some(root)) = (&mut self.selection, &self.root) else {
            return;
        };
        selection.pointer = Some(pointer);
        let rows = match selection.visible_in(root) {
            Some((list, shown)) if matches!(list.state, InstanceState::Scrollable(_)) => {
                match pointer.1 {
                    y if y <= shown.rect.row => -1,
                    y if y + 1 >= shown.rect.rows().end => 1,
                    _ => 0,
                }
            }
            _ => 0,
        };
        selection.scrolling = (rows != 0).then_some(Scrolling { rows, last_ms });
        if rows != 0 {
            self.scroll_selected_list(rows);
        }
        self.extend_selection();
        self.needs_render = true;
    }

    /// The pointer rests at an edge: scroll on.
    pub(super) fn scroll_selection(&mut self) {
        let now = self.now_ms();
        let Some(scrolling) = self.selection.as_mut().and_then(|s| s.scrolling.as_mut()) else {
            return;
        };
        if now.saturating_sub(scrolling.last_ms) >= SCROLL_INTERVAL_MS {
            scrolling.last_ms = now;
            let rows = scrolling.rows;
            if self.scroll_selected_list(rows) {
                self.extend_selection();
                self.needs_render = true;
            }
        }
    }

    pub(super) fn selection_scrolls(&self) -> bool {
        (self.selection.as_ref()).is_some_and(|selection| selection.scrolling.is_some())
    }

    fn selected_widget(&mut self) -> Option<&mut WidgetInstance> {
        self.selection.as_ref()?.widget_in(self.root.as_mut()?)
    }

    /// Returns whether the list has moved.
    fn scroll_selected_list(&mut self, rows: i32) -> bool {
        let list = self.selected_widget().map(|widget| &mut widget.state);
        let Some(InstanceState::Scrollable(state)) = list else {
            return false;
        };
        let before = state.scroll_y;
        state.scroll_by(rows);
        state.scroll_y != before
    }

    /// Select up to the pointer.
    fn extend_selection(&mut self) {
        if let (Some(selection), Some(root)) = (&mut self.selection, &self.root) {
            let shown = selection.visible_in(root);
            if let (Some((widget, shown)), Some(pointer)) = (shown, selection.pointer) {
                selection.end = place_at(widget, shown, pointer);
            }
        }
    }

    pub(super) fn finish_selection(&mut self, pointer: (u16, u16)) -> Option<String> {
        if let Some(selection) = &mut self.selection {
            selection.pointer = selection.pointer.and(Some(pointer));
        }
        self.extend_selection();
        let selection = self.selection.take()?;
        selection.pointer?;
        self.needs_render = true;
        let widget = selection.widget_in(self.root.as_mut()?)?;
        selection.text(widget)
    }
}
