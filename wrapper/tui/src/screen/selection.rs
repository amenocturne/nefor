//! Selecting text with the mouse: where a drag may start, what it covers, how the list under it
//! scrolls along, and the text that is copied.

use std::ops::Range;
use std::time::{Duration, Instant};

use super::Screen;
use crate::frame::{letters_in, Cell, Frame};
use crate::layout::{Rect, Size};
use crate::widget::{Node, Widget};

/// The time between two rows, while the pointer rests at the edge of a list. A person can still
/// follow it.
const SCROLL_INTERVAL: Duration = Duration::from_millis(60);

/// The left button is down on a widget that lets its text be selected.
pub(super) struct Selection {
    /// Of the widget.
    key: String,
    start: Place,
    end: Place,
    /// Where the pointer was dragged to. A click alone selects nothing.
    pointer: Option<(usize, usize)>,
    scrolling: Option<Scrolling>,
}

/// A cell of what a widget shows. In a list the row counts from the start of its content, so
/// that the place stays on its text when the list scrolls.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    row: usize,
    col: usize,
}

/// The pointer is at the edge of a list, which scrolls until it leaves.
struct Scrolling {
    rows: isize,
    next: Instant,
}

impl Selection {
    fn start(key: String, view: &mut Node, pointer: (usize, usize)) -> Option<Self> {
        let place = place_at(view.named(&key)?, pointer)?;
        Some(Self {
            key,
            start: place,
            end: place,
            pointer: None,
            scrolling: None,
        })
    }

    /// Select up to the pointer.
    fn extend(&mut self, view: &mut Node) {
        let widget = view.named(&self.key);
        let place = widget
            .zip(self.pointer)
            .and_then(|(widget, pointer)| place_at(widget, pointer));
        self.end = place.unwrap_or(self.end);
    }

    fn first_and_last(&self) -> (Place, Place) {
        (self.start.min(self.end), self.start.max(self.end))
    }

    /// The columns it covers in a row: as in a text, all from the first place to the last one.
    fn cols(&self, row: usize, width: usize) -> Range<usize> {
        let (first, last) = self.first_and_last();
        if row < first.row || row > last.row {
            return 0..0;
        }
        let start = if row == first.row { first.col } else { 0 };
        let end = if row == last.row { last.col + 1 } else { width };
        start..end.min(width)
    }

    /// Reverse the colors of what it covers.
    pub(super) fn draw(&self, view: &mut Node, frame: &mut Frame) {
        if self.pointer.is_none() {
            return;
        }
        let Some((widget, rect)) = view.named(&self.key).and_then(|w| Some((&*w, w.place?))) else {
            return;
        };
        let (first_row, _) = content(widget, rect.size);
        for (at, row) in rect.rows().enumerate() {
            let cols = self.cols(first_row + at, rect.size.width);
            if let Some(row) = frame.row_mut(row) {
                let row = &mut row[rect.cols()];
                let covered = whole_letters(row, cols);
                for cell in &mut row[covered] {
                    cell.style.reverse = !cell.style.reverse;
                }
            }
        }
    }

    /// The text it covers. The widget is drawn anew for this, because the rows may no longer be
    /// on the screen.
    fn text(&self, widget: &mut Node) -> Option<String> {
        let (_, size) = content(widget, widget.place?.size);
        let (first, last) = self.first_and_last();
        let rows = first.row..size.height.min(last.row + 1);
        let covered = Size {
            height: rows.len(),
            ..size
        };
        let mut frame = Frame::part(covered, first.row);
        match &mut widget.widget {
            Widget::Scrollable(list) => list.child.draw(Rect::whole(size), &mut frame),
            _ => widget.draw(Rect::whole(size), &mut frame),
        }
        let rows = rows.zip(&frame.rows).map(|(number, row)| {
            let covered = whole_letters(row, self.cols(number, size.width));
            let mut text = String::new();
            letters_in(&row[covered]).for_each(|(_, letter)| letter.copy(&mut text));
            text.trim_end_matches(' ').to_owned()
        });
        Some(rows.collect::<Vec<_>>().join("\n"))
    }
}

/// `cols`, and the rest of the wide letters and joined emoji that they cut.
fn whole_letters(row: &[Cell], cols: Range<usize>) -> Range<usize> {
    let mut covered: Option<Range<usize>> = None;
    let mut start = None;
    for (taken, letter) in letters_in(row) {
        let first = start.unwrap_or(taken.start);
        start = letter.is_joined_to_next().then_some(first);
        if start.is_none() && first < cols.end && cols.start < taken.end {
            covered.get_or_insert(first..first).end = taken.end.min(row.len());
        }
    }
    covered.unwrap_or_default()
}

fn is_selectable(node: &Node) -> bool {
    match &node.widget {
        Widget::Scrollable(_) | Widget::TextInput(_) => true,
        Widget::Column(column) => column.selectable,
        _ => false,
    }
}

/// What can be selected in a widget as large as `size`: the first row that is in sight, and the
/// size of all of it.
fn content(widget: &Node, size: Size) -> (usize, Size) {
    match &widget.widget {
        Widget::Scrollable(list) => (list.state.first_row, list.content_size(size.width)),
        _ => (0, size),
    }
}

/// The place at a cell of the screen, or the nearest one that is in sight.
fn place_at(widget: &Node, (x, y): (usize, usize)) -> Option<Place> {
    let rect = widget.place?;
    let (first_row, Size { width, .. }) = content(widget, rect.size);
    let row = y.saturating_sub(rect.row).min(rect.size.height - 1);
    Some(Place {
        row: first_row + row,
        col: x.saturating_sub(rect.col).min(width.saturating_sub(1)),
    })
}

impl Screen {
    pub(super) fn start_selection(&mut self, pointer: (usize, usize)) {
        self.is_changed |= self.selection.take().is_some();
        self.selection = self.view.as_mut().and_then(|view| {
            let key = view.key_at(pointer, &is_selectable)?;
            Selection::start(key, view, pointer)
        });
    }

    pub(super) fn drag_selection(&mut self, pointer: (usize, usize)) {
        let (Some(selection), Some(view)) = (&mut self.selection, &mut self.view) else {
            return;
        };
        selection.pointer = Some(pointer);
        let widget = view.named(&selection.key);
        let list = widget.filter(|widget| matches!(widget.widget, Widget::Scrollable(_)));
        let rows = match (list.and_then(|list| list.place), pointer) {
            (Some(place), (_, y)) if y <= place.row => -1,
            (Some(place), (_, y)) if y + 1 >= place.rows().end => 1,
            _ => 0,
        };
        let next = Instant::now();
        selection.scrolling = (rows != 0).then_some(Scrolling { rows, next });
        self.scroll_selection();
    }

    /// When to call [`Self::scroll_selection`], while the pointer rests at the edge of a list.
    pub fn next_scroll(&self) -> Option<Instant> {
        let scrolling = self.selection.as_ref()?.scrolling.as_ref()?;
        Some(scrolling.next)
    }

    /// Scroll on by a row, and select up to the pointer.
    pub fn scroll_selection(&mut self) {
        let (Some(selection), Some(view)) = (&mut self.selection, &mut self.view) else {
            return;
        };
        if let Some(scrolling) = &mut selection.scrolling {
            scrolling.next = Instant::now() + SCROLL_INTERVAL;
            if let Some(Node {
                widget: Widget::Scrollable(list),
                ..
            }) = view.named(&selection.key)
            {
                list.state.scroll_by(scrolling.rows);
            }
        }
        selection.extend(view);
        self.is_changed = true;
    }

    /// The text that was selected, if the pointer was dragged at all.
    pub(super) fn finish_selection(&mut self, pointer: (usize, usize)) -> Option<String> {
        let mut selection = self.selection.take()?;
        selection.pointer.as_mut().map(|at| *at = pointer)?;
        self.is_changed = true;
        let view = self.view.as_mut()?;
        selection.extend(view);
        selection.text(view.named(&selection.key)?)
    }
}
