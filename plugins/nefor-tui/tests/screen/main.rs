//! What a person sees and what the config is told: views and events go in as they do from the
//! config and the terminal, and the screen is read as text.

mod drawing;
mod keys;
mod layout;
mod letters;
mod lists;
mod markdown;
mod mouse;
mod prompt;
mod views;

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use nefor_tui::screen::Request;
use serde_json::{json, Value};

const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
const DRAG: MouseEventKind = MouseEventKind::Drag(MouseButton::Left);
const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);
const WHEEL_UP: MouseEventKind = MouseEventKind::ScrollUp;
const WHEEL_DOWN: MouseEventKind = MouseEventKind::ScrollDown;

struct Screen(nefor_tui::screen::Screen);

impl Screen {
    fn new(width: u16, height: u16) -> Self {
        Self(nefor_tui::screen::Screen::new(width, height))
    }

    /// A screen that shows `view`.
    fn with(width: u16, height: u16, view: Value) -> Self {
        let mut screen = Self::new(width, height);
        screen.view(view);
        screen
    }

    /// Returns the bytes it is drawn with.
    fn view(&mut self, root: Value) -> String {
        self.send(json!({"kind": "view", "root": root}));
        self.draw()
    }

    fn send(&mut self, frame: Value) -> Option<Request> {
        self.0.show(frame.to_string().as_bytes())
    }

    /// The bytes that bring the terminal up to date.
    fn draw(&mut self) -> String {
        self.0.draw();
        self.0.take_output()
    }

    /// The rows of the screen without the blanks at their ends.
    fn shown(&mut self) -> String {
        self.0.draw();
        let text = self.0.text();
        let rows: Vec<_> = text.lines().map(str::trim_end).collect();
        rows.join("\n").trim_end().to_owned()
    }

    fn resize(&mut self, width: u16, height: u16) -> String {
        self.0.handle(Event::Resize(width, height));
        self.draw()
    }

    /// Press keys written as `a`, `enter` or `shift+alt+left`.
    fn press(&mut self, keys: &str) {
        for key in keys.split_whitespace() {
            self.0.handle(Event::Key(key_event(key)));
        }
    }

    fn paste(&mut self, text: &str) {
        self.0.handle(Event::Paste(text.to_owned()));
    }

    fn mouse(&mut self, kind: MouseEventKind, column: u16, row: u16) -> String {
        self.0.handle(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }));
        self.draw()
    }

    /// Drag with the left button and return the text that is copied.
    fn select(&mut self, from: (u16, u16), to: (u16, u16)) -> Option<String> {
        self.mouse(DOWN, from.0, from.1);
        self.mouse(DRAG, to.0, to.1);
        self.release(to)
    }

    fn release(&mut self, at: (u16, u16)) -> Option<String> {
        self.mouse(UP, at.0, at.1);
        let release = self.inputs().pop().unwrap();
        assert_eq!(release["kind"], "mouse.release");
        release["selected_text"].as_str().map(str::to_owned)
    }

    /// What the config was told since the last call.
    fn inputs(&mut self) -> Vec<Value> {
        let lines = self.0.take_inputs().into_iter();
        lines
            .map(|line| {
                assert!(line.ends_with('\n'));
                serde_json::from_str::<Value>(&line).unwrap()["input"].take()
            })
            .collect()
    }
}

fn key_event(key: &str) -> KeyEvent {
    let mut parts: Vec<&str> = key.split('+').collect();
    let code = match parts.pop().unwrap() {
        "space" => KeyCode::Char(' '),
        "enter" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "backtab" => KeyCode::BackTab,
        "escape" => KeyCode::Esc,
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "f5" => KeyCode::F(5),
        letter => KeyCode::Char(letter.parse().unwrap()),
    };
    let held = parts.into_iter().map(|name| match name {
        "shift" => KeyModifiers::SHIFT,
        "ctrl" => KeyModifiers::CONTROL,
        "alt" => KeyModifiers::ALT,
        "super" => KeyModifiers::SUPER,
        _ => panic!("no modifier {name}"),
    });
    KeyEvent::new(code, held.fold(KeyModifiers::NONE, KeyModifiers::union))
}

/// The screen a view gives.
fn shown(width: u16, height: u16, view: Value) -> String {
    Screen::with(width, height, view).shown()
}

/// The bytes a view is drawn with.
fn drawn(width: u16, height: u16, view: Value) -> String {
    Screen::new(width, height).view(view)
}

fn text(content: &str) -> Value {
    json!({"kind": "text", "content": content})
}

fn column(children: impl IntoIterator<Item = Value>) -> Value {
    json!({"kind": "column", "children": children.into_iter().collect::<Vec<_>>()})
}

fn row(children: impl IntoIterator<Item = Value>) -> Value {
    json!({"kind": "row", "children": children.into_iter().collect::<Vec<_>>()})
}

fn expanded(flex: u16, child: Value) -> Value {
    json!({"kind": "expanded", "flex": flex, "child": child})
}

fn fill(char: &str) -> Value {
    json!({"kind": "fill", "char": char})
}

fn list(child: Value) -> Value {
    json!({"kind": "scrollable", "key": "list", "child": child})
}

/// A list that stays at its end.
fn transcript(child: Value) -> Value {
    with(list(child), json!({"stick_to_end": true}))
}

fn lines(count: usize) -> Value {
    column((0..count).map(|at| text(&format!("line {at}"))))
}

/// `value` with some of its fields replaced.
fn with(mut value: Value, fields: Value) -> Value {
    let fields = fields.as_object().unwrap().clone();
    value.as_object_mut().unwrap().extend(fields);
    value
}
