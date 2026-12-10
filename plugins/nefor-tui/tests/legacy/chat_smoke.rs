#[path = "../../../../tests/support/tui_chat.rs"]
mod chat_harness;

use nefor_tui::engine::Engine;
use serde_json::{Map as JsonMap, Value as JsonValue};

fn render_str(engine: &mut Engine) -> String {
    engine
        .render_if_dirty()
        .expect("render")
        .map(|bytes| String::from_utf8(bytes).expect("ansi is utf-8"))
        .unwrap_or_default()
}

fn dispatch_event_from(engine: &mut Engine, source: &str, body: JsonValue) {
    let map: JsonMap<String, JsonValue> = body.as_object().expect("event body").clone();
    engine
        .dispatch_envelope_from(&map, source)
        .expect("dispatch event");
}

#[test]
fn chat_lua_loads_and_renders_initial_frame() {
    let mut engine = Engine::new(80, 24).expect("engine");
    chat_harness::load_chat_scenario(&mut engine);
    let out = engine
        .render_if_dirty()
        .expect("render")
        .map(|bytes| String::from_utf8(bytes).expect("ansi is utf-8"))
        .unwrap_or_default();
    assert!(
        out.contains("mock-model"),
        "initial statusline should show configured default model: {out:?}"
    );
    assert!(
        !out.contains("Start chatting to see stats"),
        "configured defaults should replace pre-chat placeholder: {out:?}"
    );
    for needle in ["type a message", "ype a message", "/help for keys"] {
        assert!(
            !out.contains(needle),
            "input placeholder should be empty, found {needle:?} in: {out:?}"
        );
    }
}

#[test]
fn private_new_keeps_the_edited_prompt_across_activation_without_submitting() {
    use nefor_tui::input::KeyMessage;
    use serde_json::json;

    let mut engine = Engine::new(80, 24).expect("engine");
    engine
        .load_scenario(&format!(
            "tui._private_channel = true\n{}",
            chat_harness::chat_lua_source()
        ))
        .expect("load private chat");
    engine.take_emit_queue();
    // The terminal pump paints the current controlled value before each action.
    let key = |engine: &mut Engine, name: &str| {
        render_str(engine);
        engine
            .handle_key(KeyMessage {
                name: name.into(),
                mods: vec![],
            })
            .expect("key");
    };
    let draft = |engine: &Engine| {
        engine
            .state_table()
            .unwrap()
            .get::<String>("input_value")
            .unwrap()
    };
    let start = |engine: &mut Engine, producer: &str, session: &str, request: Option<&str>| {
        let mut frame = json!({"kind": "sessions.session_start", "producer_id": producer, "session_id": session});
        if let Some(request) = request {
            frame["request_id"] = json!(request);
        }
        dispatch_event_from(engine, "sessions", frame);
    };
    start(&mut engine, "old", "first", None);
    render_str(&mut engine);
    engine.handle_paste("/new").unwrap();
    key(&mut engine, "enter");
    assert_eq!(draft(&engine), "", "the old command must not be carried");
    let switch = engine.take_emit_queue();
    assert_eq!(switch.len(), 1);
    let request = switch[0].1["next_session"]["request_id"].as_str().unwrap();

    for ch in ["c", "a", "f", "é", "x"] {
        key(&mut engine, ch);
    }
    key(&mut engine, "left");
    key(&mut engine, "enter");
    assert!(
        engine.take_emit_queue().is_empty(),
        "old session got a submission"
    );
    dispatch_event_from(
        &mut engine,
        "sessions",
        json!({
            "kind": "sessions.session_end", "producer_id": "old", "session_id": "first"
        }),
    );
    start(&mut engine, "wrong", "unrelated", Some("wrong-request"));
    assert_eq!(draft(&engine), "caféx");
    start(&mut engine, "next", "second", Some(request));
    assert!(
        engine.take_emit_queue().is_empty(),
        "activation replayed Enter"
    );
    assert_eq!(draft(&engine), "caféx");
    // The cursor must still be before x, on a valid boundary after é.
    render_str(&mut engine);
    engine.handle_paste(" au lait").unwrap();
    key(&mut engine, "delete");
    assert_eq!(draft(&engine), "café au lait");
    assert!(engine.take_emit_queue().is_empty());
    key(&mut engine, "enter");
    let sent = engine.take_emit_queue();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["kind"], "chat.input.submit");
    assert_eq!(sent[0].1["text"], "café au lait");
    assert_eq!(draft(&engine), "");
    key(&mut engine, "enter");
    assert!(engine.take_emit_queue().is_empty());
}
