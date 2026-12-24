use super::*;
use crate::desc::WidgetDescription;
use crate::reconciler::Reconciler;

fn key(name: &str, mods: Vec<&'static str>) -> KeyMessage {
    KeyMessage {
        name: name.into(),
        mods,
    }
}

fn ti(key: &str, focused: bool, value: &str) -> WidgetDescription {
    WidgetDescription::TextInput {
        key: Some(key.into()),
        value: value.into(),
        clear_on_submit: false,
        focused,
        on_change: Some("input.changed".into()),
        on_submit: Some("input.submit".into()),
        min_lines: 1,
        max_lines: 1,
        placeholder: None,
        style: None,
        selectable: false,
    }
}

fn column(children: Vec<WidgetDescription>) -> WidgetDescription {
    WidgetDescription::Column {
        children,
        gap: 0,
        key: None,
        selectable: false,
    }
}

fn build(desc: WidgetDescription) -> Reconciler {
    let mut r = Reconciler::new();
    r.reconcile(desc);
    r
}

#[test]
fn editing_key_classifier_identifies_printables() {
    assert!(is_editing_key(&key("a", vec![]), 1));
    assert!(is_editing_key(&key("A", vec!["shift"]), 1));
    assert!(is_editing_key(&key("?", vec![]), 1));
    assert!(is_editing_key(&key("space", vec![]), 1));
}

#[test]
fn editing_key_classifier_identifies_named() {
    assert!(is_editing_key(&key("backspace", vec![]), 1));
    assert!(is_editing_key(&key("left", vec![]), 1));
    assert!(is_editing_key(&key("right", vec!["shift"]), 1));
    assert!(is_editing_key(&key("home", vec![]), 1));
    assert!(is_editing_key(&key("enter", vec![]), 1));
}

#[test]
fn editing_key_classifier_rejects_modifier_prefixed() {
    assert!(!is_editing_key(&key("b", vec!["ctrl"]), 1));
    assert!(!is_editing_key(&key("escape", vec![]), 1));
    assert!(!is_editing_key(&key("tab", vec![]), 1));
    assert!(!is_editing_key(&key("f5", vec![]), 1));
    assert!(!is_editing_key(&key("pageup", vec![]), 1));
}

#[test]
fn editing_key_classifier_handles_ctrl_editing_subset() {
    assert!(is_editing_key(&key("a", vec!["ctrl"]), 1));
    assert!(is_editing_key(&key("v", vec!["ctrl"]), 1));
    assert!(is_editing_key(&key("z", vec!["ctrl"]), 1));
    assert!(is_editing_key(&key("y", vec!["ctrl"]), 1));
}

#[test]
fn editing_key_classifier_lets_ctrl_c_bubble() {
    // Ctrl+C is the universal "exit/cancel" in raw-mode terminals;
    // text_input must not absorb it.
    assert!(!is_editing_key(&key("c", vec!["ctrl"]), 1));
    assert!(!is_editing_key(&key("c", vec!["ctrl"]), 6));
}

#[test]
fn focused_text_input_bubbles_ctrl_c_to_lua() {
    let mut r = build(ti("input", true, "hi"));
    let root = r.root.as_mut().unwrap();
    let decision = route_key(root, &key("c", vec!["ctrl"]));
    assert_eq!(
        decision,
        RouteDecision::Bubble,
        "Ctrl+C must bubble even when a text_input is focused"
    );
}

#[test]
fn editing_key_classifier_shift_enter_only_when_multiline() {
    assert!(!is_editing_key(&key("enter", vec!["shift"]), 1));
    assert!(is_editing_key(&key("enter", vec!["shift"]), 4));
}

#[test]
fn focused_text_input_absorbs_printable() {
    let mut r = build(ti("input", true, "hi"));
    let root = r.root.as_mut().unwrap();
    // After the first sync the cursor sits at the end of the new
    // value ("hi" → cursor=2, browser-input semantics for external
    // value installs). 'a' therefore appends to the end.
    let decision = route_key(root, &key("a", vec![]));
    match decision {
        RouteDecision::Changed {
            target_key,
            value,
            on_change,
        } => {
            assert_eq!(target_key, "input");
            assert_eq!(value, "hia");
            assert_eq!(on_change.as_deref(), Some("input.changed"));
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
}

#[test]
fn unfocused_input_bubbles_all_keys() {
    let mut r = build(ti("input", false, "hi"));
    let root = r.root.as_mut().unwrap();
    let decision = route_key(root, &key("a", vec![]));
    assert_eq!(decision, RouteDecision::Bubble);
}

#[test]
fn focused_input_bubbles_modifier_prefixed_keys() {
    let mut r = build(ti("input", true, "hi"));
    let root = r.root.as_mut().unwrap();
    // Ctrl+B/S/G are NOT readline editing keys — they bubble so a
    // composition above can use them as shortcuts (Ctrl+B = sidebar
    // toggle, etc.). Ctrl+A/E/U/K/W now ABSORB into the editor as
    // their readline equivalents (line start/end, kill-to-start,
    // kill-to-end, delete-word-back) — covered separately below.
    for k in ["b", "s", "g"] {
        let decision = route_key(root, &key(k, vec!["ctrl"]));
        assert_eq!(decision, RouteDecision::Bubble, "ctrl+{k}");
    }
    let escape = route_key(root, &key("escape", vec![]));
    assert_eq!(escape, RouteDecision::Bubble);
    let tab = route_key(root, &key("tab", vec![]));
    assert_eq!(tab, RouteDecision::Bubble);
}

#[test]
fn focused_input_absorbs_readline_editing_chords() {
    // Ctrl+A/E/U/K/W are readline editing chords — absorb them
    // into the focused text_input.
    for k in ["a", "e", "u", "k", "w"] {
        assert!(
            is_editing_key(&key(k, vec!["ctrl"]), 1),
            "ctrl+{k} should be an editing key"
        );
    }
}

#[test]
fn focused_input_absorbs_alt_word_motion_chords() {
    // Alt+Backspace / Alt+Delete delete-word; Alt+Left/Right move
    // by word. All absorb into the focused text_input.
    for name in ["left", "right", "backspace", "delete"] {
        assert!(
            is_editing_key(&key(name, vec!["alt"]), 1),
            "alt+{name} should be an editing key"
        );
    }
}

#[test]
fn alt_left_moves_cursor_word_back() {
    // End-to-end via the router: Alt+Left should land the cursor
    // at the start of the previous word.
    let multi = WidgetDescription::TextInput {
        key: Some("input".into()),
        value: "foo bar baz".into(),
        clear_on_submit: false,
        focused: true,
        on_change: None,
        on_submit: None,
        min_lines: 1,
        max_lines: 1,
        placeholder: None,
        style: None,
        selectable: false,
    };
    let mut r = build(multi);
    let root = r.root.as_mut().unwrap();
    // The first sync seeds cursor at end (=11). Alt+Left → start
    // of "baz" (=8).
    let _ = route_key(root, &key("left", vec!["alt"]));
    match &root.state {
        InstanceState::TextInput(s) => assert_eq!(s.cursor, 8),
        _ => panic!("expected text_input state"),
    }
}

#[test]
fn alt_backspace_deletes_word_back() {
    let single = WidgetDescription::TextInput {
        key: Some("input".into()),
        value: "foo bar".into(),
        clear_on_submit: false,
        focused: true,
        on_change: Some("input.changed".into()),
        on_submit: None,
        min_lines: 1,
        max_lines: 1,
        placeholder: None,
        style: None,
        selectable: false,
    };
    let mut r = build(single);
    let root = r.root.as_mut().unwrap();
    let decision = route_key(root, &key("backspace", vec!["alt"]));
    match decision {
        RouteDecision::Changed { value, .. } => {
            assert_eq!(value, "foo ");
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
}

#[test]
fn enter_on_focused_input_submits_without_changing_value() {
    let mut r = build(ti("input", true, "hello"));
    let root = r.root.as_mut().unwrap();
    let decision = route_key(root, &key("enter", vec![]));
    match decision {
        RouteDecision::Submitted {
            value, on_submit, ..
        } => {
            assert_eq!(value, "hello");
            assert_eq!(on_submit.as_deref(), Some("input.submit"));
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
}

#[test]
fn shift_enter_inserts_newline_on_multiline() {
    let multi = WidgetDescription::TextInput {
        key: Some("input".into()),
        value: "hi".into(),
        clear_on_submit: false,
        focused: true,
        on_change: None,
        on_submit: None,
        min_lines: 1,
        max_lines: 4,
        placeholder: None,
        style: None,
        selectable: false,
    };
    let mut r = build(multi);
    let root = r.root.as_mut().unwrap();
    // Cursor starts at 0 by default; sync sets last_value.
    let _ = route_key(root, &key("end", vec![])); // jump to end
    let decision = route_key(root, &key("enter", vec!["shift"]));
    match decision {
        RouteDecision::Changed { value, .. } => {
            assert_eq!(value, "hi\n");
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
}

#[test]
fn first_focused_wins_when_multiple_declared() {
    // Both inputs declare focused=true. The router picks the first.
    let mut r = build(column(vec![
        ti("first", true, "a"),
        ti("second", true, "b"),
    ]));
    let root = r.root.as_mut().unwrap();
    let decision = route_key(root, &key("x", vec![]));
    match decision {
        RouteDecision::Changed { target_key, .. } => {
            assert_eq!(target_key, "first");
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
}

#[test]
fn single_focused_input_inside_column_absorbs_keys() {
    let mut r = build(column(vec![ti("a", false, ""), ti("b", true, "X")]));
    let root = r.root.as_mut().unwrap();
    let decision = route_key(root, &key("y", vec![]));
    match decision {
        RouteDecision::Changed {
            target_key, value, ..
        } => {
            assert_eq!(target_key, "b");
            // First sync lands cursor at end of installed value
            // (browser-input semantics for an external value), so 'y'
            // appends after "X".
            assert_eq!(value, "Xy");
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
    let unfocused = &r.root.as_ref().unwrap().children[0];
    match &unfocused.state {
        InstanceState::TextInput(s) => assert_eq!(s.last_value, ""),
        _ => panic!("expected text_input state on unfocused child"),
    }
}

// ── Up/Down arrow bubbling at content edges (Mac PgUp/PgDn parity) ─

fn ti_state(value: &str, cursor: usize, viewport_width: u16) -> TextInputState {
    TextInputState {
        last_value: value.into(),
        cursor,
        viewport_width,
        ..TextInputState::default()
    }
}

#[test]
fn up_arrow_bubbles_when_cursor_on_first_line() {
    // Multi-line input, cursor anywhere on visual row 0 → Up bubbles
    // so the chat surface can scroll the transcript.
    let s = ti_state("first\nsecond\nthird", 2, 80);
    assert!(arrow_should_bubble(&s, "up", 8));
}

#[test]
fn up_arrow_moves_cursor_when_cursor_on_middle_line() {
    // Cursor on the middle row → Up has somewhere to go, absorb.
    let value = "first\nsecond\nthird";
    let mid = "first\n".len() + 2; // inside "second"
    let s = ti_state(value, mid, 80);
    assert!(!arrow_should_bubble(&s, "up", 8));
}

#[test]
fn down_arrow_bubbles_when_cursor_on_last_line() {
    // Cursor on the final visual row → Down bubbles.
    let value = "first\nsecond\nthird";
    let last = value.len() - 1; // inside "third"
    let s = ti_state(value, last, 80);
    assert!(arrow_should_bubble(&s, "down", 8));
}

#[test]
fn single_line_input_bubbles_both_up_and_down() {
    // max_lines == 1 → arrows always bubble regardless of cursor.
    let s = ti_state("hello", 3, 80);
    assert!(arrow_should_bubble(&s, "up", 1));
    assert!(arrow_should_bubble(&s, "down", 1));
}

#[test]
fn arrow_should_bubble_handles_zero_viewport_via_hard_newlines() {
    // Pre-layout (viewport_width == 0): fall back to logical rows.
    let s = ti_state("abc\ndef\nghi", 5, 0); // cursor in "def" (mid)
    assert!(!arrow_should_bubble(&s, "up", 8));
    assert!(!arrow_should_bubble(&s, "down", 8));
    let s_top = ti_state("abc\ndef\nghi", 1, 0); // cursor in "abc"
    assert!(arrow_should_bubble(&s_top, "up", 8));
    let s_bot = ti_state("abc\ndef\nghi", 9, 0); // cursor in "ghi"
    assert!(arrow_should_bubble(&s_bot, "down", 8));
}

#[test]
fn focused_multiline_bubbles_up_at_first_row() {
    // route_key end-to-end: focused multi-line input with cursor on
    // the first visual row — Up must bubble, not absorb. The first
    // sync lands the cursor at the end of the value, so we manually
    // park it on row 0 before exercising the router.
    let multi = WidgetDescription::TextInput {
        key: Some("input".into()),
        value: "abc\ndef".into(),
        clear_on_submit: false,
        focused: true,
        on_change: None,
        on_submit: None,
        min_lines: 1,
        max_lines: 4,
        placeholder: None,
        style: None,
        selectable: false,
    };
    let mut r = build(multi);
    let root = r.root.as_mut().unwrap();
    match &mut root.state {
        InstanceState::TextInput(s) => s.cursor = 0,
        _ => panic!("expected text_input state"),
    }
    let decision = route_key(root, &key("up", vec![]));
    assert_eq!(
        decision,
        RouteDecision::Bubble,
        "Up at first visual row must bubble to Lua"
    );
}

#[test]
fn focused_multiline_absorbs_up_when_cursor_on_second_row() {
    let multi = WidgetDescription::TextInput {
        key: Some("input".into()),
        value: "abc\ndef".into(),
        clear_on_submit: false,
        focused: true,
        on_change: None,
        on_submit: None,
        min_lines: 1,
        max_lines: 4,
        placeholder: None,
        style: None,
        selectable: false,
    };
    let mut r = build(multi);
    let root = r.root.as_mut().unwrap();
    // Walk cursor to the second row first by pressing End then Down.
    let _ = route_key(root, &key("end", vec![]));
    let _ = route_key(root, &key("down", vec![]));
    let decision = route_key(root, &key("up", vec![]));
    match decision {
        RouteDecision::Handled => {}
        other => panic!("Up on second row should be absorbed, got {other:?}"),
    }
}

#[test]
fn focused_singleline_bubbles_arrow_up_and_down() {
    // Single-line input absorbs printables but bubbles Up/Down so
    // they can drive transcript scrolling.
    let mut r = build(ti("input", true, "hello"));
    let root = r.root.as_mut().unwrap();
    assert_eq!(route_key(root, &key("up", vec![])), RouteDecision::Bubble);
    assert_eq!(route_key(root, &key("down", vec![])), RouteDecision::Bubble);
}

// ── bracketed-paste routing (issue #36) ─────────────────────────

fn ti_multiline(key: &str, focused: bool, value: &str, max_lines: u16) -> WidgetDescription {
    WidgetDescription::TextInput {
        key: Some(key.into()),
        value: value.into(),
        clear_on_submit: false,
        focused,
        on_change: Some("input.changed".into()),
        on_submit: Some("input.submit".into()),
        min_lines: 1,
        max_lines,
        placeholder: None,
        style: None,
        selectable: false,
    }
}

#[test]
fn paste_inserts_entire_string_in_one_buffer_mutation() {
    // Regression for issue #36: pasted text must land via insert_str
    // (one mutation), not as N separate insert_char calls. The
    // assertion is structural — the post-paste value contains the
    // full 200-char paste, not a prefix that grew character-by-
    // character through a per-key path.
    let mut r = build(ti_multiline("input", true, "", 6));
    let root = r.root.as_mut().unwrap();
    let payload: String = "x".repeat(200);
    let decision = route_paste(root, &payload);
    match decision {
        RouteDecision::Changed {
            target_key,
            value,
            on_change,
        } => {
            assert_eq!(target_key, "input");
            assert_eq!(value.len(), 200);
            assert_eq!(value, payload);
            assert_eq!(on_change.as_deref(), Some("input.changed"));
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
}

#[test]
fn paste_with_newlines_lands_verbatim_on_multiline_input() {
    // A 5-line paste into a multi-line input keeps the embedded
    // \n separators — they look the same as Shift+Enter.
    let mut r = build(ti_multiline("input", true, "", 6));
    let root = r.root.as_mut().unwrap();
    let payload = "line1\nline2\nline3\nline4\nline5";
    match route_paste(root, payload) {
        RouteDecision::Changed { value, .. } => {
            assert_eq!(value, payload);
            assert_eq!(value.matches('\n').count(), 4);
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
}

#[test]
fn paste_with_newlines_into_single_line_input_flattens_to_spaces() {
    // Single-line input can't represent multi-row content; flatten
    // \n / \r to spaces rather than silently dropping characters
    // (which would corrupt the user's clipboard payload).
    let mut r = build(ti_multiline("input", true, "", 1));
    let root = r.root.as_mut().unwrap();
    let payload = "alpha\nbeta\rgamma";
    match route_paste(root, payload) {
        RouteDecision::Changed { value, .. } => {
            assert_eq!(value, "alpha beta gamma");
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
}

#[test]
fn paste_strips_carriage_return_pairs_in_multiline() {
    // Windows-style CRLF normalises to LF so wrap_value's hard-
    // newline detection sees the row break.
    let mut r = build(ti_multiline("input", true, "", 6));
    let root = r.root.as_mut().unwrap();
    let payload = "a\r\nb\r\nc";
    match route_paste(root, payload) {
        RouteDecision::Changed { value, .. } => {
            assert_eq!(value, "a\nb\nc");
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
}

#[test]
fn paste_with_no_focused_input_drops_silently() {
    let mut r = build(ti_multiline("input", false, "", 6));
    let root = r.root.as_mut().unwrap();
    let decision = route_paste(root, "anything");
    assert_eq!(decision, RouteDecision::Bubble);
}

#[test]
fn paste_inserts_at_cursor_replacing_selection_semantics() {
    // insert_str is the same primitive Shift+Enter and printable
    // chars use, so paste must inherit cursor-position semantics:
    // insert at cursor, append after the existing value when the
    // cursor sits at the end (browser-input default after sync).
    let mut r = build(ti_multiline("input", true, "prefix-", 6));
    let root = r.root.as_mut().unwrap();
    match route_paste(root, "PASTE") {
        RouteDecision::Changed { value, .. } => {
            assert_eq!(value, "prefix-PASTE");
        }
        other => panic!("unexpected decision, got {other:?}"),
    }
}
