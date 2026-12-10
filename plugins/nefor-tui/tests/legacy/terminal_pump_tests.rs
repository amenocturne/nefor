use super::{paint, pump_terminal_events, Engine};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use nefor_tui::ansi::SYNC_BEGIN;
use std::time::Instant;

#[path = "../../../../tests/support/tui_chat.rs"]
mod chat_harness;

fn burst(engine: &mut Engine, events: impl IntoIterator<Item = Event>) -> String {
    let mut frames = Vec::new();
    pump_terminal_events(
        engine,
        &mut frames,
        &mut Instant::now(),
        events.into_iter().map(Ok),
    )
    .expect("pump queued terminal events");
    String::from_utf8(frames).expect("UTF-8 frame output")
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn paste(text: &str) -> Event {
    Event::Paste(text.into())
}

fn mouse(kind: MouseEventKind) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    })
}

fn take_submitted_texts(engine: &mut Engine) -> Vec<String> {
    engine
        .take_emit_queue()
        .into_iter()
        .map(|(target, body)| {
            assert_eq!(target.as_deref(), Some("engine"));
            assert_eq!(body["kind"], "chat.input.submit");
            body["text"].as_str().expect("submit text").to_owned()
        })
        .collect()
}

fn chat() -> Engine {
    let mut engine = Engine::new(80, 24).expect("engine");
    chat_harness::load_chat_scenario(&mut engine);
    engine
}

#[test]
fn busy_pastes_submit_two_exact_drafts_in_one_burst() {
    let mut engine = chat();
    burst(&mut engine, [paste("first"), key(KeyCode::Enter)]);
    assert_eq!(take_submitted_texts(&mut engine), ["first"]);
    paint(&mut engine, &mut Vec::new(), &mut Instant::now()).expect("paint busy composer");

    burst(
        &mut engine,
        [
            paste("Queue the copper note"),
            key(KeyCode::Enter),
            paste("Queue the silver note"),
            key(KeyCode::Enter),
        ],
    );
    assert_eq!(
        take_submitted_texts(&mut engine),
        ["Queue the copper note", "Queue the silver note"]
    );
}

#[test]
fn escape_returns_focus_to_composer_before_queued_paste() {
    let mut engine = chat();
    let frames = burst(
        &mut engine,
        [
            paste("/raw"),
            key(KeyCode::Enter),
            key(KeyCode::Esc),
            paste("back in the composer"),
            key(KeyCode::Enter),
        ],
    );
    assert_eq!(take_submitted_texts(&mut engine), ["back in the composer"]);
    assert!(
        frames.contains("Usage: /raw <number>"),
        "warning was not painted: {frames:?}"
    );
}

#[test]
fn queued_click_targets_the_geometry_just_written_to_the_terminal() {
    let mut engine = Engine::new(40, 8).expect("engine");
    engine
        .load_scenario(
            r#"
        tui.start {
          initial_state = { swapped = false },
          view = function(s)
            local top = tui.text { key = "top", content = "top row" }
            local bottom = tui.text { key = "bottom", content = "bottom row" }
            return tui.column { children = s.swapped and { bottom, top } or { top, bottom } }
          end,
          update = function(msg, s)
            if msg.kind == "key.tab" then s.swapped = true end
            if msg.kind == "mouse.click" then s.clicked = msg.target_key end
            return s, {}
          end,
        }
    "#,
        )
        .expect("scenario");
    paint(&mut engine, &mut Vec::new(), &mut Instant::now()).expect("initial paint");

    let frames = burst(
        &mut engine,
        [
            key(KeyCode::Tab),
            mouse(MouseEventKind::Down(MouseButton::Right)),
        ],
    );
    let state = engine.state_table().expect("state");
    assert_eq!(
        state.get::<String>("clicked").expect("clicked key"),
        "bottom"
    );
    assert!(
        frames
            .find("bottom row")
            .zip(frames.find("top row"))
            .is_some_and(|(b, t)| b < t),
        "the reordered geometry must actually be painted: {frames:?}"
    );
}

#[test]
fn rejected_submit_keeps_the_draft_and_cursor_for_next_queued_edit() {
    let mut engine = Engine::new(40, 8).expect("engine");
    engine
        .load_scenario(
            r#"
        tui.start {
          initial_state = { value = "" },
          view = function(s)
            return tui.text_input { key = "input", value = s.value,
              focused = true, on_change = "edit", on_submit = "submit" }
          end,
          update = function(msg, s)
            if msg.kind == "edit" then s.value = msg.value end
            if msg.kind == "submit" then s.rejected = msg.value end
            return s, {}
          end,
        }
    "#,
        )
        .expect("scenario");
    burst(
        &mut engine,
        [
            paste("ab"),
            key(KeyCode::Left),
            key(KeyCode::Enter),
            key(KeyCode::Char('x')),
        ],
    );
    let state = engine.state_table().expect("state");
    assert_eq!(
        state.get::<String>("rejected").expect("submitted draft"),
        "ab"
    );
    assert_eq!(state.get::<String>("value").expect("edited draft"), "axb");
}

#[test]
fn queued_resizes_coalesce_and_clean_actions_do_not_paint() {
    let mut engine = Engine::new(40, 8).expect("engine");
    engine
        .load_scenario(super::PLACEHOLDER_SCENARIO)
        .expect("scenario");
    let frames = burst(
        &mut engine,
        [
            Event::Resize(60, 9),
            mouse(MouseEventKind::Moved),
            Event::Resize(80, 10),
            paste("no focus"),
            paste("still no focus"),
        ],
    );
    assert_eq!(frames.matches(SYNC_BEGIN).count(), 1, "{frames:?}");
}
