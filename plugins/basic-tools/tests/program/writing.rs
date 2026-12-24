//! `write_file` in one step, and how a text is changed, which is the same in two.

use serde_json::{json, Value};

use crate::program::Program;

#[test]
fn a_whole_file_is_written_with_the_folders_it_needs() {
    let mut program = Program::start();
    program.folder.put("old", "a longer text");
    for (path, text, answer) in [
        ("new", "Ж\n", "wrote 3 bytes to new"),
        ("a/b/new", "x", "wrote 1 bytes to a/b/new"),
        ("old", "short", "wrote 5 bytes to old"),
        ("old", "", "wrote 0 bytes to old"),
    ] {
        let wrote = program.ask("write_file", json!({"path": path, "new_string": text}));
        assert_eq!(wrote.unwrap(), answer);
        assert_eq!(program.folder.text(path), text);
    }
    let refused = program.ask("write_file", json!({"path": "home", "new_string": "x"}));
    assert_eq!(refused.unwrap_err(), "path is a directory: home");
}

/// Both ways to write, in a file with this text.
fn edit(before: &[u8], old: &str, new: &str) -> [(Result<Value, String>, Vec<u8>); 2] {
    let args = json!({"path": "file", "old_string": old, "new_string": new});
    let mut direct = Program::start();
    direct.folder.put("file", before);
    let answer = direct.ask("write_file", args.clone());
    let direct = (answer, direct.folder.get("file").unwrap());

    let mut prepared = Program::start_prepared();
    prepared.folder.put("file", before);
    let handle = prepared.prepare("1", args.clone()).unwrap();
    let answer = prepared.execute("1", handle, args);
    [direct, (answer, prepared.folder.get("file").unwrap())]
}

#[test]
fn an_exact_text_is_replaced_where_it_is_the_only_one() {
    for (before, old, new, after, lines, bytes) in [
        ("a\nbeta\nc\n", "beta", "BETA", "a\nBETA\nc\n", 1, 0),
        ("keep remove keep", " remove", "", "keep keep", 1, -7),
        ("a\nb\nc", "b", "1\n2\n3", "a\n1\n2\n3\nc", 4, 4),
        ("a\nb\nc\n", "b\nc\n", "", "a\n", 2, -4),
        ("€😀Ж", "😀", ".", "€.Ж", 1, -3),
    ] {
        for (answer, written) in edit(before.as_bytes(), old, new) {
            assert_eq!(
                answer.unwrap(),
                format!("edited file; changed {lines} line(s), byte delta {bytes}")
            );
            assert_eq!(String::from_utf8(written).unwrap(), after);
        }
    }
}

#[test]
fn a_file_where_the_text_is_not_clear_stays_as_it_is() {
    let bad = |problem| format!("invalid args for tool `write_file`: {problem}");
    let nul_at_the_end = "x".repeat(8191) + "\0";
    for (before, old, problem) in [
        (
            &b"text"[..],
            "none",
            bad("`old_string` was not found in the file"),
        ),
        (
            b"x x",
            "x",
            bad("`old_string` matched multiple locations; provide more surrounding context"),
        ),
        (b"x\0", "x", "file appears to be binary: file".into()),
        (
            nul_at_the_end.as_bytes(),
            "x\0",
            "file appears to be binary: file".into(),
        ),
        (b"x\xff", "x", "file is not valid UTF-8: file".into()),
    ] {
        for (answer, written) in edit(before, old, "y") {
            assert_eq!(answer.unwrap_err(), problem);
            assert_eq!(written, before);
        }
    }
}

#[test]
fn only_an_existing_file_can_be_changed() {
    let mut program = Program::start();
    for (path, problem) in [
        ("none", "file not found: none"),
        ("home", "path is a directory: home"),
    ] {
        let args = json!({"path": path, "old_string": "x", "new_string": "y"});
        assert_eq!(program.ask("write_file", args).unwrap_err(), problem);
    }
    assert_eq!(program.folder.get("none"), None);
}

#[test]
fn a_call_must_say_what_to_write() {
    let mut direct = Program::start();
    let mut prepared = Program::start_prepared();
    for (args, problem) in [
        (json!(null), "args must be a JSON object"),
        (
            json!({"new_string": "x"}),
            "missing required string field `path`",
        ),
        (
            json!({"path": "", "new_string": "x"}),
            "`path` must be non-empty",
        ),
        (
            json!({"path": "file"}),
            "missing required string field `new_string`",
        ),
        (
            json!({"path": "file", "new_string": 1}),
            "missing required string field `new_string`",
        ),
        (
            json!({"path": "file", "new_string": "x", "old_string": ""}),
            "`old_string` must be non-empty when present",
        ),
        (
            json!({"path": "file", "new_string": "x", "old_string": null}),
            "`old_string` must be a string when present",
        ),
        (
            json!({"path": "file", "new_string": "x", "old_string": "x"}),
            "`old_string` and `new_string` must differ",
        ),
    ] {
        let problem = format!("invalid args for tool `write_file`: {problem}");
        let refused = direct.ask("write_file", args.clone());
        assert_eq!(refused.unwrap_err(), problem);
        assert_eq!(prepared.prepare("1", args).unwrap_err(), problem);
    }
    assert_eq!(direct.folder.get("file"), None);
}
