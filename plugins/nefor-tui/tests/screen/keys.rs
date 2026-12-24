use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, ModifierKeyCode};
use nefor_tui::key::from_key_event;

const NONE: KeyModifiers = KeyModifiers::NONE;
const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;
const ALT: KeyModifiers = KeyModifiers::ALT;

#[test]
fn a_key_has_the_same_name_in_every_terminal() {
    for (code, mods, kind) in [
        (KeyCode::Char('q'), NONE, "key.q"),
        (KeyCode::Char('?'), NONE, "key.?"),
        (KeyCode::Char(' '), NONE, "key.space"),
        (KeyCode::Enter, NONE, "key.enter"),
        (KeyCode::Esc, NONE, "key.escape"),
        (KeyCode::F(5), NONE, "key.f5"),
        // A terminal sends a capital with or without having applied shift.
        (KeyCode::Char('a'), SHIFT, "key.A"),
        (KeyCode::Char('A'), SHIFT, "key.A"),
        (KeyCode::Tab, SHIFT, "key.shift_tab"),
        (KeyCode::Right, ALT, "key.alt_right"),
        // In a chord the case says only that shift or caps lock was on.
        (KeyCode::Char('b'), CTRL, "key.ctrl_b"),
        (KeyCode::Char('B'), CTRL, "key.ctrl_b"),
        (KeyCode::Char('F'), ALT, "key.alt_f"),
        (KeyCode::Char('b'), CTRL | SHIFT, "key.shift_ctrl_b"),
        (KeyCode::Char('x'), CTRL | ALT, "key.ctrl_alt_x"),
    ] {
        let key = from_key_event(&KeyEvent::new(code, mods)).unwrap();
        assert_eq!(key.kind(), kind);
    }
}

#[test]
fn a_release_and_a_modifier_alone_are_no_keys() {
    let released = KeyEvent::new_with_kind(KeyCode::Char('a'), NONE, KeyEventKind::Release);
    assert_eq!(from_key_event(&released), None);
    let shift = KeyCode::Modifier(ModifierKeyCode::LeftShift);
    assert_eq!(from_key_event(&KeyEvent::new(shift, SHIFT)), None);
}
