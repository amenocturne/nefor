use super::*;

#[test]
fn parse_string_chunk_form() {
    let msg = r#"[string "init.lua"]:7: attempt to call a nil value"#;
    let loc = parse_line(msg, &PathBuf::from("/tmp/init.lua")).expect("parse ok");
    assert_eq!(loc.line, 7);
    assert_eq!(loc.file, PathBuf::from("/tmp/init.lua"));
}

#[test]
fn parse_named_chunk_form() {
    let msg = "/tmp/init.lua:12: bad argument #1";
    let loc = parse_line(msg, &PathBuf::from("/tmp/init.lua")).expect("parse ok");
    assert_eq!(loc.line, 12);
}

#[test]
fn parse_unknown_form_returns_none() {
    assert!(parse_line("something else entirely", &PathBuf::from("/tmp/x")).is_none());
}

#[test]
fn display_location_without_col() {
    let loc = LuaSourceLocation {
        file: PathBuf::from("/x/init.lua"),
        line: 3,
        col: None,
    };
    assert_eq!(format!("{loc}"), "/x/init.lua:3");
}

#[test]
fn display_location_with_col() {
    let loc = LuaSourceLocation {
        file: PathBuf::from("/x/init.lua"),
        line: 3,
        col: Some(9),
    };
    assert_eq!(format!("{loc}"), "/x/init.lua:3:9");
}
