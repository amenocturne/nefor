//! What a person sees and what the config is told: views and events go in as
//! they do from the config and the terminal, and the screen is read as text.

mod drawing;
mod keys;
mod layout;
mod letters;
mod lists;
mod markdown;
mod mouse;
mod prompt;
mod views;

use std::time::Duration;

use nefor_tui::encode_input;
use nefor_tui::engine::Engine;
use nefor_tui::key::KeyMessage;
use nefor_tui::mouse::{MouseKind, MouseMessage};
use nefor_tui::view_protocol::{DisplayCommand, DisplayFrame};
use serde_json::{json, Value};

struct Screen {
    engine: Engine,
}

impl Screen {
    fn new(width: u16, height: u16) -> Self {
        let mut engine = Engine::new(width, height);
        engine.take_inputs();
        Self { engine }
    }

    /// A screen that shows `view`.
    fn with(width: u16, height: u16, view: Value) -> Self {
        let mut screen = Self::new(width, height);
        screen.view(view);
        screen
    }

    fn view(&mut self, root: Value) {
        self.send(json!({"kind": "view", "root": root}));
    }

    fn send(&mut self, frame: Value) {
        match serde_json::from_value(frame).unwrap() {
            DisplayFrame::View(update) => self.engine.update_view(update).unwrap(),
            DisplayFrame::Scroll(command) => self.engine.apply_scroll_command(command).unwrap(),
            DisplayFrame::Command(DisplayCommand::SetValue {
                key,
                value,
                expected,
            }) => self
                .engine
                .set_value(&key.0, &value, expected.as_deref())
                .unwrap(),
            DisplayFrame::Command(command) => panic!("{command:?} is for the terminal"),
        }
        self.draw();
    }

    /// The bytes that bring the terminal up to date.
    fn draw(&mut self) -> String {
        let bytes = self.engine.render_if_dirty().unwrap_or_default();
        String::from_utf8(bytes).unwrap()
    }

    /// The rows of the screen without the blanks at their ends.
    fn shown(&self) -> String {
        let snapshot = self.engine.snapshot();
        let rows: Vec<_> = snapshot.lines().map(str::trim_end).collect();
        rows.join("\n").trim_end().to_owned()
    }

    fn wait(&mut self, time: Duration) {
        self.engine.advance_time(time);
        self.draw();
    }

    fn resize(&mut self, width: u16, height: u16) -> String {
        self.engine.handle_resize(width, height);
        self.draw()
    }

    /// Press keys written as `a`, `enter` or `shift+alt+left`.
    fn press(&mut self, keys: &str) {
        for key in keys.split_whitespace() {
            let mut parts: Vec<&str> = key.split('+').collect();
            let name = parts.pop().unwrap().to_owned();
            let known = ["shift", "ctrl", "alt", "super"];
            let mods = known.into_iter().filter(|m| parts.contains(m)).collect();
            self.engine.handle_key(KeyMessage { name, mods });
            self.draw();
        }
    }

    fn paste(&mut self, text: &str) {
        self.engine.handle_paste(text);
        self.draw();
    }

    fn mouse(&mut self, kind: MouseKind, button: &'static str, x: u16, y: u16) -> String {
        self.engine.handle_mouse(MouseMessage {
            kind,
            x,
            y,
            button: Some(button),
            mods: Vec::new(),
        });
        self.draw()
    }

    fn wheel(&mut self, direction: &'static str, x: u16, y: u16) {
        self.mouse(MouseKind::Wheel, direction, x, y);
    }

    /// Drag with the left button and return the text that is copied.
    fn select(&mut self, from: (u16, u16), to: (u16, u16)) -> Option<String> {
        self.mouse(MouseKind::Click, "left", from.0, from.1);
        self.mouse(MouseKind::Drag, "left", to.0, to.1);
        self.mouse(MouseKind::Up, "left", to.0, to.1);
        let release = self.inputs().pop().unwrap();
        release["selected_text"].as_str().map(str::to_owned)
    }

    /// What the config was told since the last call.
    fn inputs(&mut self) -> Vec<Value> {
        let inputs = self.engine.take_inputs().into_iter();
        inputs
            .map(|input| {
                let line = encode_input(input).unwrap();
                serde_json::from_slice::<Value>(&line).unwrap()["input"].take()
            })
            .collect()
    }
}

/// The screen a view gives.
fn shown(width: u16, height: u16, view: Value) -> String {
    Screen::with(width, height, view).shown()
}

/// The bytes a view is drawn with.
fn drawn(width: u16, height: u16, view: Value) -> String {
    let mut screen = Screen::new(width, height);
    let update = json!({"kind": "view", "root": view});
    let update = serde_json::from_value(update).unwrap();
    screen.engine.update_view(update).unwrap();
    screen.draw()
}

fn text(content: &str) -> Value {
    json!({"kind": "text", "content": content, "wrap": "word"})
}

fn column(children: impl IntoIterator<Item = Value>) -> Value {
    let children: Vec<_> = children.into_iter().collect();
    json!({"kind": "column", "gap": 0, "selectable": false, "children": children})
}

fn row(children: impl IntoIterator<Item = Value>) -> Value {
    let children: Vec<_> = children.into_iter().collect();
    json!({"kind": "row", "gap": 0, "children": children})
}

fn expanded(flex: u16, child: Value) -> Value {
    json!({"kind": "expanded", "flex": flex, "fit": "tight", "child": child})
}

fn fill(char: &str) -> Value {
    json!({"kind": "fill", "char": char})
}

fn list(key: &str, child: Value) -> Value {
    json!({"kind": "scrollable", "key": key, "scrollbar": "never", "selectable": true, "child": child})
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

fn style(attributes: Value) -> Value {
    let plain = json!({"bold": false, "italic": false, "underline": false, "reverse": false, "strikethrough": false});
    with(plain, attributes)
}
