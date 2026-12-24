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
            frame,
        )
        .unwrap()
        .is_continue()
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
                let line = crate::input_protocol::encode_input(event).unwrap();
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
       "min_lines":1,"max_lines":3,"selectable":false,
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
fn replacement_footer_fits_the_terminal_without_a_resize_replay() {
    let mut t = Terminal::new();
    t.input();
    t.events([Event::Resize(150, 43)]);
    t.input();
    t.view(text("retained view", "label"));
    t.paint();

    let footer = |identity: &str| {
        json!({"kind":"row", "gap":0, "children":[
            {"kind":"expanded", "flex":3, "fit":"loose", "child":text(identity, "identity")},
            text(" │ 108k · 12%  ", "context"),
            {"kind":"expanded", "flex":1, "fit":"loose", "child":{
                "kind":"spans", "wrap":"none", "spans":[
                    {"text":"  272k   │     740k      │872k", "style":{"bg":{"rgb":[95,135,215]},"bold":false,"italic":false,"underline":false,"reverse":false,"strikethrough":false}}
                ]
            }}
        ]})
    };
    let long = "SAFE │ organization/provider-long-context-preview-with-reasoning-v2026-12-09";
    t.view(footer(long));
    t.paint();
    assert!(t.input().is_empty());
    let wide = t.engine.snapshot();
    let row = wide.lines().next().unwrap();
    assert!(row.starts_with(long), "{row:?}");
    assert!(
        row.contains("108k · 12%    272k   │     740k      │872k"),
        "{row:?}"
    );

    t.events([Event::Resize(40, 8)]);
    t.paint();
    let narrow = t.engine.snapshot();
    let row = narrow.lines().next().unwrap();
    assert!(row.starts_with("SAFE │ organiz"), "{row:?}");
    assert!(row.contains("│ 108k · 12%    272k"), "{row:?}");

    t.view(footer("SAFE │ short"));
    t.paint();
    assert!(t.engine.snapshot().starts_with("SAFE │ short │ 108k · 12%"));
}

#[test]
fn append_paints_in_order_without_reverting_a_local_edit() {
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
    t.frame(json!({"kind":"set_value","key":"editor","value":""}));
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
        "scroll_y":22-crate::widgets::scrollable::WHEEL_STEP_ROWS,"scroll_y_max":22,"viewport_height":8,"action":"list.moved"})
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

#[test]
fn a_rejected_view_or_append_is_shown_and_the_view_stays() {
    let kept = |n| column(vec![json!({"kind":"kept"}); n]);
    for (rejected, reason) in [
        (
            json!({"kind":"append","key":"missing","text":"x"}),
            "missing",
        ),
        (json!({"kind":"view","root":{"kind":"unknown"}}), "invalid"),
        (json!({"kind":"view","root":kept(8)}), "not on screen"),
    ] {
        let mut t = Terminal::new();
        let mut rows = vec![text("", ""); 6];
        rows.push(text("before", "stream"));
        t.view(column(rows));
        t.paint();
        assert!(t.frame(rejected));
        assert!(t.frame(json!({"kind":"append","key":"stream","text":" after"})));
        t.paint();
        let shown = t.engine.snapshot();
        let words = shown.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(words.contains(reason), "{shown}");
        assert!(words.ends_with("before after"), "{shown}");
    }
}

#[test]
fn streaming_preserves_manual_scroll_until_an_explicit_repin() {
    let mut t = Terminal::new();
    let mut rows: Vec<_> = (0..20)
        .map(|i| text(&format!("row {i:02}"), &format!("line{i}")))
        .collect();
    rows.push(json!({"kind":"markdown","source":"first","wrap":"word","key":"stream"}));
    t.view(json!({"kind":"scrollable","key":"list","selectable":true,"stick_to":"end","scrollbar":"never",
        "child":column(rows)}));
    t.paint();
    assert!(t.engine.snapshot().contains("first"));
    t.events([mouse(MouseEventKind::ScrollUp, 0, 3)]);
    t.paint();
    let before = t.engine.snapshot();
    assert!(!before.contains("first"));
    assert!(t.frame(json!({"kind":"append","key":"stream","text":"\n\nstreamed tail"})));
    t.paint();
    assert_eq!(t.engine.snapshot(), before);
    assert!(t.frame(json!({"kind":"scroll_into_view","key":"list"})));
    t.paint();
    assert!(t.engine.snapshot().contains("streamed tail"));
}

#[test]
fn another_session_starts_at_its_end_when_the_last_one_was_scrolled_up() {
    let list = |n: usize| {
        let rows = (0..n).map(|i| text(&format!("row {i:02}"), &format!("line{i}")));
        json!({"kind":"scrollable","key":"list","selectable":true,"stick_to":"end",
            "scrollbar":"auto","child":column(rows.collect())})
    };
    for between in [text("loading", "progress"), list(0)] {
        let mut t = Terminal::new();
        t.view(list(20));
        t.paint();
        t.events([mouse(MouseEventKind::ScrollUp, 0, 3)]);
        t.paint();
        assert!(!t.engine.snapshot().contains("row 19"));
        t.view(between);
        t.paint();
        t.view(list(20));
        t.paint();
        assert!(t.engine.snapshot().contains("row 19"));
    }
}

#[test]
fn selection_keeps_its_anchor_outside_the_viewport_during_drag_autoscroll() {
    use std::time::Duration;

    for (offset, start, edge, expected) in [(0, 2, 7, (2, 15)), (15, 5, 0, (7, 20))] {
        let mut t = Terminal::new();
        t.input();
        t.view(json!({"kind":"scrollable","key":"list","selectable":true,"stick_to":"end","scrollbar":"never",
            "child":column((0..30).map(|i| json!({"kind":"text","content":format!("row {i:02}"),"wrap":"none"})).collect())}));
        assert!(t.frame(json!({"kind":"scroll_to","key":"list","y":offset})));
        t.events([
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                if edge == 0 { 5 } else { 0 },
                start,
            ),
            mouse(
                MouseEventKind::Drag(MouseButton::Left),
                if edge == 0 { 0 } else { 5 },
                edge,
            ),
        ]);
        assert!(t.engine.has_drag_auto_scroll_latch());
        for _ in 0..7 {
            t.engine.advance_time(Duration::from_secs(1));
            assert!(t.engine.drive_drag_auto_scroll_tick());
            t.paint();
        }
        let anchor = format!("row {:02}", offset + start);
        assert!(!t.engine.snapshot().contains(&anchor));
        t.events([mouse(
            MouseEventKind::Up(MouseButton::Left),
            if edge == 0 { 0 } else { 5 },
            edge,
        )]);
        assert!(!t.engine.has_drag_auto_scroll_latch());
        let events = t.input();
        let release = events.last().unwrap();
        assert_eq!(release["kind"], "mouse.release");
        assert_eq!(release["target_key"], "list");
        assert_eq!(
            release["selected_text"],
            (expected.0..=expected.1)
                .map(|i| format!("row {i:02}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        t.engine.advance_time(Duration::from_secs(1));
        assert!(!t.engine.drive_drag_auto_scroll_tick());
    }
}

#[test]
fn a_view_that_keeps_children_draws_what_the_whole_view_would() {
    let list = || {
        let rows = (0..12).map(|i| text(&format!("row {i}"), &format!("r{i}")));
        json!({"kind":"scrollable","key":"list","stick_to":"end","scrollbar":"auto",
            "selectable":true,"child":column(rows.collect())})
    };
    let screen = |list: Value, prompt: Value, clock: &str| {
        column(vec![
            json!({"kind":"expanded","flex":1,"fit":"tight","child":list}),
            prompt,
            text(clock, "clock"),
        ])
    };
    let kept = || json!({"kind":"kept"});
    let mut whole = Terminal::new();
    let mut partial = Terminal::new();
    for t in [&mut whole, &mut partial] {
        t.view(screen(list(), input(""), "1s"));
        t.paint();
        t.events([key(KeyCode::Char('x'), KeyModifiers::NONE)]);
        assert!(t.frame(json!({"kind":"scroll_by","key":"list","delta":-4})));
    }
    whole.view(screen(list(), input(""), "2s"));
    partial.view(json!({"kind":"column","gap":0,"selectable":false,
        "children":[kept(), kept(), text("2s", "clock")]}));
    whole.paint();
    partial.paint();
    let drawn = partial.engine.snapshot();
    assert!(
        drawn.contains("2s") && drawn.contains("row 2") && drawn.contains('x'),
        "{drawn}"
    );
    assert_eq!(drawn, whole.engine.snapshot());
}

#[test]
fn a_selection_below_the_first_row_copies_a_nested_scrollable() {
    let mut t = Terminal::new();
    let list = json!({"kind":"scrollable","key":"list","scrollbar":"never","selectable":false,
        "child":text("one\ntwo\nthree", "rows")});
    let mut panel = column(vec![
        text("title", "title"),
        json!({"kind":"constrained","max_height":3,"child":list}),
    ]);
    panel["key"] = json!("panel");
    panel["selectable"] = json!(true);
    t.view(panel);
    t.events([
        mouse(MouseEventKind::Down(MouseButton::Left), 0, 2),
        mouse(MouseEventKind::Drag(MouseButton::Left), 4, 3),
        mouse(MouseEventKind::Up(MouseButton::Left), 4, 3),
    ]);
    assert_eq!(t.input().last().unwrap()["selected_text"], "two\nthree");
}

#[test]
fn time_alone_redraws_only_for_the_next_animation_frame() {
    let mut t = Terminal::new();
    t.view(text("still", "label"));
    assert!(t.engine.wants_tick());
    t.paint();
    assert!(!t.engine.wants_tick());

    t.view(
        json!({"kind":"animation","key":"spinner","frames":[{"text":"A"},{"text":"B"}],
        "duration_ms":120_000,"iterations":null,"direction":"forward"}),
    );
    t.paint();
    assert!(t.engine.wants_tick());
    t.engine.advance_animations();
    assert!(t.engine.render_if_dirty().is_none());
    t.engine.advance_time(Duration::from_secs(60));
    t.paint();
    assert!(t.engine.snapshot().starts_with('B'));
}

#[test]
fn animation_samples_elapsed_time_and_holds_its_final_frame() {
    use std::time::Duration;

    let mut t = Terminal::new();
    t.view(
        json!({"kind":"animation","key":"spinner","frames":[{"text":"A"},{"text":"B"},{"text":"C"},{"text":"D"}],
        "duration_ms":40_000,"iterations":2,"direction":"forward"}),
    );
    t.paint();
    assert!(t.engine.snapshot().starts_with('A'));
    for (advance, frame) in [(15, 'B'), (10, 'C'), (10, 'D'), (10, 'A')] {
        assert!(t.engine.wants_tick());
        t.engine.advance_time(Duration::from_secs(advance));
        t.paint();
        assert!(t.engine.snapshot().starts_with(frame));
    }
    t.engine.advance_time(Duration::from_secs(40));
    t.paint();
    assert!(!t.engine.wants_tick());
    assert!(t.engine.snapshot().starts_with('D'));
}

#[test]
fn a_frontend_error_is_visible_without_a_view_and_does_not_consume_keys() {
    let mut t = Terminal::new();
    t.input();
    t.frame(json!({"kind":"frontend_error","message":"view: broken"}));
    t.paint();
    assert!(t.engine.snapshot().starts_with("view: broken"));
    t.events([
        key(KeyCode::Tab, KeyModifiers::NONE),
        key(KeyCode::Enter, KeyModifiers::NONE),
    ]);
    let events = t.input();
    assert_eq!(events[0]["kind"], "key.tab");
    assert_eq!(events[1]["kind"], "key.enter");
    t.view(column(vec![
        text("recovered", "label"),
        text("below", "more"),
    ]));
    t.paint();
    let shown = t.engine.snapshot();
    assert!(shown.starts_with("view: broken") && shown.contains("\nbelow"));
    t.frame(json!({"kind":"frontend_error"}));
    t.paint();
    assert!(t.engine.snapshot().starts_with("recovered"));
}

#[test]
fn a_new_view_keeps_the_keyed_selection_and_cursor() {
    let mut t = Terminal::new();
    t.view(column(vec![text("old", "transcript"), input("")]));
    t.events([
        Event::Paste("café".into()),
        key(KeyCode::Left, KeyModifiers::SHIFT),
    ]);
    t.input();
    t.view(column(vec![
        text("new transcript", "transcript"),
        input("stale"),
    ]));
    t.events([key(KeyCode::Char('s'), KeyModifiers::NONE)]);
    assert_eq!(t.input()[0]["value"], "cafs");
    t.paint();
    assert!(t.engine.snapshot().contains("new transcript"));
    assert!(t.engine.snapshot().contains("cafs"));
}

#[test]
fn rapid_pastes_and_submits_do_not_need_a_config_clear() {
    let mut t = Terminal::new();
    let mut root = input("");
    root["clear_on_submit"] = json!(true);
    t.view(root);
    t.input();
    t.events(["copper", "silver", "gold"].into_iter().flat_map(|draft| {
        [
            Event::Paste(draft.into()),
            key(KeyCode::Enter, KeyModifiers::NONE),
        ]
    }));
    let messages = t.input();
    assert_eq!(messages.len(), 6);
    for (pair, draft) in messages
        .as_chunks::<2>()
        .0
        .iter()
        .zip(["copper", "silver", "gold"])
    {
        assert_eq!(pair[0]["kind"], "input.change");
        assert_eq!(pair[0]["value"], draft);
        assert_eq!(pair[1]["kind"], "input.submit");
        assert_eq!(pair[1]["value"], draft);
    }
    t.events([Event::Paste("next".into())]);
    t.frame(json!({"kind":"set_value","key":"editor","value":"","expected":""}));
    t.paint();
    assert!(t.engine.snapshot().starts_with("next"));
}

#[test]
fn set_value_replaces_only_the_named_draft_and_remount_starts_fresh() {
    let mut t = Terminal::new();
    let mut other = input("unrelated");
    other["key"] = json!("other");
    other["focused"] = json!(false);
    t.view(column(vec![input("original"), other]));
    t.frame(json!({"kind":"set_value","key":"editor","value":"replacement","expected":"original"}));
    t.paint();
    assert!(t.engine.snapshot().starts_with("replacement"));
    assert!(t.engine.snapshot().contains("unrelated"));
    let mut disabled = input("");
    disabled["key"] = json!("inactive");
    disabled["focused"] = json!(false);
    t.view(column(vec![disabled]));
    t.view(column(vec![input("fresh")]));
    t.paint();
    assert!(t.engine.snapshot().starts_with("fresh"));
}
