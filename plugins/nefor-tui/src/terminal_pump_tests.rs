use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use serde_json::{json, Value};

struct Terminal {
    engine: Engine,
    bytes: Vec<u8>,
    painted_at: Instant,
}

impl Terminal {
    fn new() -> Self {
        Self {
            engine: Engine::new(40, 8),
            bytes: Vec::new(),
            painted_at: Instant::now(),
        }
    }

    fn frame(&mut self, frame: Value) -> bool {
        apply_frame(
            &mut self.engine,
            &mut self.bytes,
            &mut self.painted_at,
            serde_json::from_value(frame.clone()).unwrap_or_else(|e| panic!("{e}: {frame}")),
        )
        .unwrap()
    }

    fn view(&mut self, root: Value) {
        assert!(self.frame(json!({"kind":"view", "root":root})));
    }

    fn events(&mut self, events: impl IntoIterator<Item = Event>) {
        pump_terminal_events(
            &mut self.engine,
            &mut self.bytes,
            &mut self.painted_at,
            events.into_iter().map(Ok),
        )
        .unwrap();
    }

    fn paint(&mut self) {
        paint(&mut self.engine, &mut self.bytes, &mut self.painted_at).unwrap();
    }

    fn input(&mut self) -> Vec<Value> {
        self.engine
            .take_inputs()
            .into_iter()
            .map(|event| {
                let line = private_channel::encode_input(event).unwrap();
                assert_eq!(line.last(), Some(&b'\n'));
                let frame: Value = serde_json::from_slice(&line).unwrap();
                assert_eq!(frame.as_object().unwrap().len(), 1);
                frame["input"].clone()
            })
            .collect()
    }
}

fn key(code: KeyCode, mods: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, mods))
}

fn text(content: &str, key: &str) -> Value {
    json!({"kind":"text", "content":content,"wrap":"none","key":key})
}

fn input(value: &str) -> Value {
    json!({"kind":"text_input","key":"editor","value":value,"focused":true,
       "min_lines":1,"max_lines":3,"cursor_blink":false,"selectable":false,
       "on_change":"draft.edited","on_submit":"draft.accepted"})
}

fn column(children: Vec<Value>) -> Value {
    json!({"kind":"column","gap":0,"selectable":false,"children":children})
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

#[test]
fn initial_and_terminal_resize_are_reported_without_waiting_for_a_view() {
    let mut t = Terminal::new();
    assert_eq!(t.input(), [json!({"kind":"resize","width":40,"height":8})]);
    t.events([Event::Resize(30, 5)]);
    assert_eq!(t.input(), [json!({"kind":"resize","width":30,"height":5})]);
    t.view(text("hello", "label"));
    t.paint();
    assert_eq!(
        t.engine
            .snapshot()
            .lines()
            .map(str::len)
            .collect::<Vec<_>>(),
        [30; 5]
    );
}

#[test]
fn append_paints_in_order_without_reverting_an_unacknowledged_edit() {
    let mut t = Terminal::new();
    t.view(column(vec![
        json!({"kind":"markdown","source":"**ca","wrap":"word","key":"stream"}),
        input(""),
    ]));
    t.events([Event::Paste("draft".into())]);
    t.paint();
    t.bytes.clear();
    assert!(t.frame(json!({"kind":"append","key":"stream","text":"fé**"})));
    assert!(t.frame(json!({"kind":"append","key":"stream","text":"\n\nnext"})));
    t.paint();
    let frame = String::from_utf8_lossy(&t.bytes);
    assert!(frame.contains("café"), "{frame:?}");
    assert!(frame.contains("next"), "{frame:?}");
    assert!(t.engine.snapshot().contains("draft"));
}

#[test]
fn raw_keys_and_complete_edits_use_generic_input_kinds() {
    let mut t = Terminal::new();
    t.input();
    t.view(input(""));
    t.events([
        Event::Paste("a\nb".into()),
        key(KeyCode::Char('!'), KeyModifiers::NONE),
        key(KeyCode::Enter, KeyModifiers::NONE),
        key(KeyCode::Char('c'), KeyModifiers::CONTROL),
    ]);
    assert_eq!(
        t.input(),
        [
            json!({"kind":"input.change","target_key":"editor","action":"draft.edited","value":"a\nb"}),
            json!({"kind":"input.change","target_key":"editor","action":"draft.edited","value":"a\nb!"}),
            json!({"kind":"input.submit","target_key":"editor","action":"draft.accepted","value":"a\nb!"}),
            json!({"kind":"key.ctrl_c","mods":["ctrl"]}),
        ]
    );
    t.view(input(""));
    t.events([
        Event::Paste("next".into()),
        key(KeyCode::Enter, KeyModifiers::NONE),
    ]);
    assert_eq!(t.input()[1]["value"], "next");
}

#[test]
fn click_and_release_report_painted_link_and_native_selection() {
    let mut t = Terminal::new();
    t.input();
    t.view(
        json!({"kind":"column","gap":0,"selectable":true,"key":"panel","children":[
            {"kind":"markdown","source":"[label](https://example.com)","wrap":"word"},
            text("selection", "line")
        ]}),
    );
    t.events([
        mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
        mouse(MouseEventKind::Up(MouseButton::Left), 0, 0),
    ]);
    let events = t.input();
    assert_eq!(
        events[0],
        json!({"kind":"mouse.click","x":0,"y":0,"button":"left","mods":[],"target_key":"panel"})
    );
    assert_eq!(
        events[1],
        json!({"kind":"mouse.release","x":0,"y":0,"button":"left","mods":[],"target_key":"panel","link":"https://example.com"})
    );
    let row = t
        .engine
        .snapshot()
        .lines()
        .position(|line| line.starts_with("selection"))
        .unwrap() as u16;
    t.events([
        mouse(MouseEventKind::Down(MouseButton::Left), 0, row),
        mouse(MouseEventKind::Drag(MouseButton::Left), 8, row),
        mouse(MouseEventKind::Up(MouseButton::Left), 8, row),
    ]);
    let events = t.input();
    assert_eq!(events[1]["kind"], "mouse.release");
    assert_eq!(events[1]["selected_text"], "selection");
    assert!(events[1].get("link").is_none());
}

#[test]
fn commands_and_wheel_scroll_the_same_full_widget_tree() {
    let mut t = Terminal::new();
    t.input();
    t.view(json!({"kind":"scrollable","key":"list","selectable":true,"stick_to":"end","scrollbar":"auto","on_scroll":"list.moved",
      "child":column((0..30).map(|i| text(&format!("row {i:02}"), &format!("line{i}"))).collect())}));
    t.paint();
    assert!(t.engine.snapshot().contains("row 29"));
    t.events([mouse(MouseEventKind::ScrollUp, 0, 2)]);
    let event = t.input().remove(0);
    assert_eq!(
        event,
        json!({"kind":"mouse.wheel","x":0,"y":2,"button":"up","mods":[],"target_key":"list",
        "scroll_y":22-nefor_tui::scrollable::WHEEL_STEP_ROWS,"scroll_y_max":22,"viewport_height":8,"action":"list.moved"})
    );
    assert!(t.frame(json!({"kind":"scroll_to","key":"list","y":0})));
    t.paint();
    assert!(t.engine.snapshot().starts_with("row 00"));
    assert!(t.frame(json!({"kind":"scroll_by","key":"list","delta":2})));
    t.paint();
    assert!(t.engine.snapshot().starts_with("row 02"));
    assert!(t.frame(json!({"kind":"scroll_reveal","key":"list","start":10,"finish":11})));
    t.paint();
    assert!(t.engine.snapshot().contains("row 10"));
    assert!(t.frame(json!({"kind":"scroll_into_view","key":"list"})));
    t.paint();
    assert!(t.engine.snapshot().contains("row 29"));
    assert!(!t.frame(json!({"kind":"close"})));
}
