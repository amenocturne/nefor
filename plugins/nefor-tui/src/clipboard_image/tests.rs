use super::*;

#[test]
fn paste_key_accepts_ctrl_or_super_v() {
    assert!(is_clipboard_image_paste_key(&KeyMessage {
        name: "v".into(),
        mods: vec!["ctrl"],
    }));
    assert!(is_clipboard_image_paste_key(&KeyMessage {
        name: "v".into(),
        mods: vec!["super"],
    }));
    assert!(!is_clipboard_image_paste_key(&KeyMessage {
        name: "v".into(),
        mods: vec![],
    }));
    assert!(!is_clipboard_image_paste_key(&KeyMessage {
        name: "v".into(),
        mods: vec!["alt"],
    }));
}

#[test]
fn save_rgba_png_writes_png_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("paste.png");
    save_rgba_png(&path, 1, 1, &[255, 0, 0, 255]).expect("save png");
    let bytes = std::fs::read(&path).expect("read png");
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[test]
fn save_rgba_png_rejects_bad_buffer_len() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("paste.png");
    let err = save_rgba_png(&path, 2, 1, &[255, 0, 0, 255]).unwrap_err();
    assert!(matches!(
        err,
        ClipboardImageError::InvalidImageBuffer {
            width: 2,
            height: 1,
            bytes: 4
        }
    ));
}
