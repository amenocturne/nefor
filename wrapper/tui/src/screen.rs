//! What the terminal shows, and what a person does to it.
//!
//! It touches no terminal: views from the config and events from the person go in, and bytes to
//! write and lines for the config come out.
//!
//! - `mouse`: clicks, links and the wheel.
//! - `selection`: selecting text with the mouse.

mod mouse;
mod selection;

use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::{Event, KeyEvent};

use self::selection::Selection;
use crate::frame::{letters_in, Frame};
use crate::keys;
use crate::layout::{Limits, Rect, Size};
use crate::protocol::{FromConfig, ToConfig};
use crate::widget::{Node, Widget};
use crate::widgets::scrollable::ScrollState;
use crate::widgets::text::Text;
use crate::widgets::text_input::{Edited, TextInput};

pub struct Screen {
    size: Size,
    view: Option<Node>,
    /// Drawn over the view, so that it needs no working config.
    error: Option<Node>,
    /// The last frame. Without it, it is not known what the terminal shows.
    shown: Option<Frame>,
    is_changed: bool,
    output: String,
    inputs: Vec<String>,
    selection: Option<Selection>,
    /// The link that the left button went down on.
    pressed_link: Option<Arc<String>>,
}

/// What the config wants of more than the screen.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Copy(String),
    /// End, and say why.
    Close(Option<String>),
}

impl Screen {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            size: size(width, height),
            view: None,
            error: None,
            shown: None,
            is_changed: false,
            output: String::new(),
            inputs: Vec::new(),
            selection: None,
            pressed_link: None,
        }
    }

    // === From the config ===

    /// Do what a line from the config says.
    pub fn show(&mut self, line: &[u8]) -> Option<Request> {
        match serde_json::from_slice(line) {
            Ok(FromConfig::View { root }) => {
                let mut view = *root;
                if let Some(old) = self.view.take() {
                    view.go_on_as(old);
                }
                self.view = Some(view);
            }
            Ok(FromConfig::Append { key, text }) => self.append(&key, &text),
            Ok(FromConfig::SetValue {
                key,
                value,
                expected,
            }) => {
                self.set_value(&key, value, &expected);
            }
            Ok(FromConfig::ScrollTo { key, y }) => self.scroll(&key, |list| list.scroll_to(y)),
            Ok(FromConfig::ScrollBy { key, delta }) => {
                self.scroll(&key, |list| list.scroll_by(delta));
            }
            Ok(FromConfig::ScrollIntoView { key }) => {
                self.scroll(&key, |list| list.scroll_to(usize::MAX));
            }
            Ok(FromConfig::ScrollReveal { key, start, finish }) => {
                self.scroll(&key, |list| list.reveal(start, finish));
            }
            Ok(FromConfig::FrontendError { message }) => self.show_error(message),
            Ok(FromConfig::Copy { text }) => return Some(Request::Copy(text)),
            Ok(FromConfig::Close { message }) => return Some(Request::Close(message)),
            Err(error) => self.reject(format!("invalid display frame: {error}")),
        }
        self.is_changed = true;
        None
    }

    fn widget(&mut self, key: &str) -> Option<&mut Widget> {
        let node = self.view.as_mut()?.named(key)?;
        Some(&mut node.widget)
    }

    /// The config answers what it has been told, and meanwhile the person types on. Those letters
    /// belong behind the new text, and the config hears what came of both.
    fn set_value(&mut self, key: &str, value: String, expected: &str) {
        let Some(Widget::TextInput(input)) = self.widget(key) else {
            return;
        };
        let Some(typed_since) = input.text().strip_prefix(expected) else {
            return;
        };
        if typed_since.is_empty() {
            input.set_text(value);
        } else {
            let value = value + typed_since;
            input.set_text(value.clone());
            self.tell(&ToConfig::Change { value });
        }
    }

    fn append(&mut self, key: &str, text: &str) {
        match self.widget(key) {
            Some(Widget::Text(widget)) => widget.append(text),
            Some(Widget::Markdown(widget)) => widget.append(text),
            _ => self.reject(format!(
                "display update rejected: no text or markdown widget with key {key:?} in the \
                 current view"
            )),
        }
    }

    fn scroll(&mut self, key: &str, scroll: impl FnOnce(&mut ScrollState)) {
        // How far a list can go depends on the size its content has in the latest view.
        self.draw();
        let Some(Widget::Scrollable(list)) = self.widget(key) else {
            return;
        };
        let before = list.state.first_row;
        scroll(&mut list.state);
        if list.state.first_row != before {
            let position = list.position();
            self.tell(&ToConfig::Scroll(position));
        }
    }

    /// A view holds only what has changed, so after one that was rejected the screen stays wrong
    /// until the next session. Say so on it.
    fn reject(&mut self, why: String) {
        tracing::warn!("{why}");
        self.show_error(Some(why));
    }

    fn show_error(&mut self, message: Option<String>) {
        let text = message.map(|message| Text::message(message.replace(char::is_control, " ")));
        self.error = text.map(|text| Widget::Text(text).into());
    }

    // === From the person ===

    pub fn handle(&mut self, event: Event) {
        if let Event::Resize(width, height) = event {
            self.size = size(width, height);
            self.shown = None;
            self.is_changed = true;
            return;
        }
        // What the event is about is on the latest view.
        self.draw();
        match event {
            Event::Key(key) => self.press(keys::with_shift_applied(key)),
            Event::Paste(text) => {
                if let Some(input) = self.focused_input() {
                    let edited = input.paste(&text);
                    self.report(edited);
                }
            }
            Event::Mouse(event) => self.handle_mouse(event),
            _ => {}
        }
    }

    fn press(&mut self, key: KeyEvent) {
        self.pressed_link = None;
        let input = self.focused_input();
        match input.map_or(Edited::Ignored, |input| input.press(key)) {
            Edited::Ignored => {
                if let Some(kind) = keys::name(key) {
                    self.tell(&ToConfig::Key { kind });
                }
            }
            edited => self.report(edited),
        }
    }

    fn report(&mut self, edited: Edited) {
        self.is_changed = true;
        match edited {
            Edited::Ignored | Edited::Nothing => {}
            Edited::Text(value) => self.tell(&ToConfig::Change { value }),
            Edited::Sent(value) => self.tell(&ToConfig::Submit { value }),
        }
    }

    /// The text input that keys and pastes go to.
    fn focused_input(&mut self) -> Option<&mut TextInput> {
        match &mut self.view.as_mut()?.find(&Node::is_focused)?.widget {
            Widget::TextInput(input) => Some(input),
            _ => None,
        }
    }

    /// Where an image that is pasted now goes, if it can be pasted.
    pub(crate) fn pasted_images(&mut self) -> Option<PathBuf> {
        self.focused_input()?.pasted_images.clone()
    }

    fn tell(&mut self, input: &ToConfig) {
        self.inputs.push(input.to_line());
    }

    /// The lines that the config has not been sent yet.
    pub fn take_inputs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.inputs)
    }

    // === To the terminal ===

    pub fn is_changed(&self) -> bool {
        self.is_changed
    }

    pub fn draw(&mut self) {
        if !std::mem::take(&mut self.is_changed) {
            return;
        }
        let whole = Rect::whole(self.size);
        let limits = Limits::up_to(self.size);
        let mut frame = Frame::new(self.size);
        if let Some(view) = &mut self.view {
            view.lay_out(limits);
            view.draw(whole, &mut frame);
            if let Some(selection) = &self.selection {
                selection.draw(view, &mut frame);
            }
        }
        if let Some(error) = &mut self.error {
            // Only the rows it needs: the view stays readable below.
            let Size { height, .. } = error.lay_out(limits);
            let size = Size {
                height,
                ..self.size
            };
            error.draw(whole.part(0, 0, size), &mut frame);
        }
        frame.write_changes(self.shown.as_ref(), &mut self.output);
        self.shown = Some(frame);
    }

    /// What the terminal has not been sent yet.
    pub fn take_output(&mut self) -> String {
        std::mem::take(&mut self.output)
    }

    /// The last frame as text, each row as wide as the terminal.
    pub fn text(&self) -> String {
        let mut rows = Vec::new();
        for row in self.shown.iter().flat_map(|frame| &frame.rows) {
            let mut text = String::new();
            letters_in(row).for_each(|(_, letter)| letter.draw(&mut text));
            rows.push(text);
        }
        rows.join("\n")
    }
}

fn size(width: u16, height: u16) -> Size {
    Size {
        width: width.into(),
        height: height.into(),
    }
}
