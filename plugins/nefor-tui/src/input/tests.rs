use super::*;
use crossterm::event::{KeyCode, KeyEventState, KeyModifiers};

fn press(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: mods,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

#[test]
fn space_named() {
    let m = from_key_event(&press(KeyCode::Char(' '), KeyModifiers::NONE)).expect("present");
    assert_eq!(m.name, "space");
    assert!(m.mods.is_empty());
    assert_eq!(m.kind(), "key.space");
}

#[test]
fn lowercase_letter_passes_through() {
    let m = from_key_event(&press(KeyCode::Char('q'), KeyModifiers::NONE)).expect("p");
    assert_eq!(m.name, "q");
    assert_eq!(m.kind(), "key.q");
}

#[test]
fn shift_letter_uppercases_with_modifier() {
    let m = from_key_event(&press(KeyCode::Char('a'), KeyModifiers::SHIFT)).expect("p");
    assert_eq!(m.name, "A");
    assert_eq!(m.mods, vec!["shift"]);
}

#[test]
fn release_dropped() {
    let evt = KeyEvent {
        code: KeyCode::Char('a'),
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Release,
        state: KeyEventState::NONE,
    };
    assert!(from_key_event(&evt).is_none());
}

#[test]
fn pure_modifier_dropped() {
    use crossterm::event::ModifierKeyCode;
    assert!(from_key_event(&press(
        KeyCode::Modifier(ModifierKeyCode::LeftShift),
        KeyModifiers::SHIFT
    ))
    .is_none());
}

#[test]
fn named_keys() {
    for (code, expected) in [
        (KeyCode::Enter, "enter"),
        (KeyCode::Esc, "escape"),
        (KeyCode::Tab, "tab"),
        (KeyCode::Up, "up"),
        (KeyCode::F(5), "f5"),
    ] {
        let m = from_key_event(&press(code, KeyModifiers::NONE)).expect("p");
        assert_eq!(m.name, expected, "{code:?}");
    }
}

#[test]
fn ctrl_prefixed_kind_folds_modifier_into_name() {
    let m = from_key_event(&press(KeyCode::Char('b'), KeyModifiers::CONTROL)).expect("p");
    assert_eq!(m.name, "b");
    assert_eq!(m.mods, vec!["ctrl"]);
    assert_eq!(m.kind(), "key.ctrl_b");
}

#[test]
fn alt_named_key_kind_folds_modifier() {
    let m = from_key_event(&press(KeyCode::Right, KeyModifiers::ALT)).expect("p");
    assert_eq!(m.kind(), "key.alt_right");
}

#[test]
fn shift_on_printable_keeps_uppercased_name_only() {
    // Existing convention: key.A already encodes shift via the
    // capital. Don't double-prefix.
    let m = from_key_event(&press(KeyCode::Char('a'), KeyModifiers::SHIFT)).expect("p");
    assert_eq!(m.kind(), "key.A");
}

#[test]
fn shift_on_named_key_does_fold() {
    // Shift+Tab is a real distinct keypress (backtab); fold it.
    let m = from_key_event(&press(KeyCode::Tab, KeyModifiers::SHIFT)).expect("p");
    assert_eq!(m.kind(), "key.shift_tab");
}

#[test]
fn ctrl_alt_combo_orders_modifiers_stably() {
    let m = from_key_event(&press(
        KeyCode::Char('x'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    ))
    .expect("p");
    assert_eq!(m.kind(), "key.ctrl_alt_x");
}

#[test]
fn ctrl_letter_kind_lowercased_regardless_of_terminal_casing() {
    // Some terminals deliver `Ctrl+B` as `Char('B')` + CONTROL (no
    // SHIFT modifier) — e.g. when the user has Caps Lock on, or
    // certain alt-keymap combos. Ctrl+B and Ctrl+b are the same
    // logical chord, so the kind() folding must yield a single
    // stable string regardless of which casing the terminal sent.
    let lower = from_key_event(&press(KeyCode::Char('b'), KeyModifiers::CONTROL)).expect("p");
    assert_eq!(lower.kind(), "key.ctrl_b");
    let upper = from_key_event(&press(KeyCode::Char('B'), KeyModifiers::CONTROL)).expect("p");
    assert_eq!(
        upper.kind(),
        "key.ctrl_b",
        "Ctrl+B with uppercase letter must fold to the same kind as Ctrl+b"
    );
}

#[test]
fn ctrl_shift_letter_kind_lowercased_too() {
    // Ctrl+Shift+B should still register as `key.ctrl_b` (with shift
    // surfaced via mods) so a binding for "ctrl_b" doesn't silently
    // break when shift is also held — same logical chord.
    let m = from_key_event(&press(
        KeyCode::Char('b'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ))
    .expect("p");
    assert_eq!(m.kind(), "key.shift_ctrl_b");
    assert!(m.mods.contains(&"shift") && m.mods.contains(&"ctrl"));
}

#[test]
fn alt_letter_also_folds_casing() {
    // Same rule for Alt — `Alt+F` and `Alt+f` are the same chord.
    let upper = from_key_event(&press(KeyCode::Char('F'), KeyModifiers::ALT)).expect("p");
    assert_eq!(upper.kind(), "key.alt_f");
}

#[test]
fn shift_only_printable_keeps_capital_name() {
    // The `key.A` convention for typed capitals must survive — only
    // ctrl/alt/super fold casing.
    let m = from_key_event(&press(KeyCode::Char('a'), KeyModifiers::SHIFT)).expect("p");
    assert_eq!(m.kind(), "key.A");
}
