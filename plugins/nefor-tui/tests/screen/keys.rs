use super::*;

#[test]
fn a_key_has_the_same_name_in_every_terminal() {
    for (key, kind) in [
        ("q", "key.q"),
        ("?", "key.?"),
        ("space", "key.space"),
        ("enter", "key.enter"),
        ("escape", "key.escape"),
        ("f5", "key.f5"),
        // A terminal sends a capital with or without having applied shift.
        ("shift+a", "key.A"),
        ("shift+A", "key.A"),
        // Some have a code of its own for shift+tab.
        ("shift+tab", "key.shift_tab"),
        ("shift+backtab", "key.shift_tab"),
        ("backtab", "key.shift_tab"),
        ("alt+right", "key.alt_right"),
        // In a chord the case says only that shift or caps lock was on.
        ("ctrl+b", "key.ctrl_b"),
        ("ctrl+B", "key.ctrl_b"),
        ("alt+F", "key.alt_f"),
        ("ctrl+shift+b", "key.shift_ctrl_b"),
        ("ctrl+alt+x", "key.ctrl_alt_x"),
    ] {
        let mut screen = Screen::new(10, 2);
        screen.press(key);
        assert_eq!(screen.inputs(), [json!({"kind": kind})], "{key}");
    }
}
