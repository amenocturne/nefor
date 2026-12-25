use super::*;

#[test]
fn ctrl_or_command_with_v_pastes() {
    let [ctrl, command, alt] = [
        KeyModifiers::CONTROL,
        KeyModifiers::SUPER,
        KeyModifiers::ALT,
    ];
    for (code, held, pastes) in [
        ('v', ctrl, true),
        ('V', ctrl, true),
        ('v', command, true),
        ('v', KeyModifiers::NONE, false),
        ('v', ctrl | alt, false),
        ('c', ctrl, false),
    ] {
        let event = Event::Key(KeyEvent::new(KeyCode::Char(code), held));
        assert_eq!(is_paste_key(&event), pastes, "{code} {held}");
    }
}

#[test]
fn an_image_is_saved_as_png_in_a_new_directory() {
    let parent = tempfile::tempdir().unwrap();
    let image = ImageData {
        width: 1,
        height: 1,
        bytes: vec![255, 0, 0, 255].into(),
    };
    let path = write(&image, &parent.path().join("images")).unwrap();
    assert!(std::fs::read(path)
        .unwrap()
        .starts_with(b"\x89PNG\r\n\x1a\n"));
}
