use super::*;

#[test]
fn move_to_uses_one_based_coords() {
    let mut s = String::new();
    write_move_to(&mut s, 0, 0);
    assert_eq!(s, "\x1b[1;1H");
    let mut s = String::new();
    write_move_to(&mut s, 4, 9);
    assert_eq!(s, "\x1b[5;10H");
}

#[test]
fn neutral_style_emits_bare_zero_reset() {
    let mut s = String::new();
    write_style(&mut s, &Style::default());
    assert_eq!(s, "\x1b[0m");
}

#[test]
fn bold_underline_sgr_payload() {
    let mut s = String::new();
    let style = Style {
        bold: true,
        underline: true,
        ..Style::default()
    };
    write_style(&mut s, &style);
    assert_eq!(s, "\x1b[0;1;4m");
}

#[test]
fn strikethrough_emits_sgr_9() {
    let mut s = String::new();
    let style = Style {
        strikethrough: true,
        ..Style::default()
    };
    write_style(&mut s, &style);
    assert_eq!(s, "\x1b[0;9m");
}

#[test]
fn fg_indexed_emits_38_5() {
    let mut s = String::new();
    let style = Style {
        fg: Some(Color::Indexed(196)),
        ..Style::default()
    };
    write_style(&mut s, &style);
    assert_eq!(s, "\x1b[0;38;5;196m");
}

#[test]
fn bg_rgb_emits_48_2() {
    let mut s = String::new();
    let style = Style {
        bg: Some(Color::Rgb(10, 20, 30)),
        ..Style::default()
    };
    write_style(&mut s, &style);
    assert_eq!(s, "\x1b[0;48;2;10;20;30m");
}
