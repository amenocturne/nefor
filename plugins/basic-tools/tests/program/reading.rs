//! `read_file`, and what no operation reads.

use std::fs::{set_permissions, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;

use serde_json::json;

use crate::program::Program;

#[test]
fn a_file_is_read_as_it_is_up_to_the_limit() {
    let mut program = Program::start();
    let most = "x".repeat(10000);
    let late_nul = "x".repeat(8192) + "\0";
    for text in ["", "\r\n\u{feff}Ж€😀\n", &most, &late_nul] {
        let path = program.folder.put("file", text);
        let read = program.ask("read_file", json!({"path": path}));
        assert_eq!(read.unwrap(), text);
    }
    let path = program.folder.put("file", most + "x");
    let refused = program.ask("read_file", json!({"path": path}));
    assert_eq!(
        refused.unwrap_err(),
        format!("file too large (10001 bytes; cap is 10000 bytes): {path}")
    );
}

#[test]
fn a_part_starts_and_ends_between_characters_and_says_where_the_next_one_is() {
    let mut program = Program::start();
    let path = program.folder.put("file", "aЖ😀b");
    for (offset, max_bytes, start, end, text) in [
        (0, 1, 0, 1, "a"),
        (0, 2, 0, 1, "a"),
        (0, 3, 0, 3, "aЖ"),
        (1, 6, 1, 7, "Ж😀"),
        (2, 4, 3, 7, "😀"),
        (4, 100, 7, 8, "b"),
        (0, 100, 0, 8, "aЖ😀b"),
        (8, 100, 8, 8, ""),
        (100, 100, 8, 8, ""),
    ] {
        let args = json!({"path": path, "offset": offset, "max_bytes": max_bytes});
        let mut part = format!("[read_file slice: bytes {start}..{end} of 8]\n{text}");
        if end < 8 {
            part += &format!("\n[... file continues; next offset: {end}; max_bytes cap: 10000]");
        }
        assert_eq!(program.ask("read_file", args).unwrap(), part);
    }
    let args = json!({"path": path, "offset": 1, "max_bytes": 1});
    assert_eq!(
        program.ask("read_file", args).unwrap_err(),
        "invalid args for tool `read_file`: no complete UTF-8 character fits max_bytes=1 at offset 1"
    );
}

#[test]
fn a_large_file_can_be_read_in_parts() {
    let mut program = Program::start();
    let path = program.folder.put("file", "x".repeat(20000) + "END");
    let end = program.ask("read_file", json!({"path": path, "offset": 19999}));
    assert_eq!(
        end.unwrap(),
        "[read_file slice: bytes 19999..20003 of 20003]\nxEND"
    );
    let args = json!({"path": path, "offset": 1, "max_bytes": 10000});
    let part = program.ask("read_file", args).unwrap();
    let begins = "[read_file slice: bytes 1..10001 of 20003]\nx";
    assert!(part.as_str().unwrap().starts_with(begins), "{part}");
}

#[test]
fn what_is_no_text_is_not_read() {
    let mut program = Program::start();
    let nul_at_the_end = "x".repeat(8191) + "\0";
    let nul_at_the_end = nul_at_the_end.as_bytes();
    for (bytes, offset, max_bytes, problem) in [
        (&b"a\0b"[..], 0, 100, "file appears to be binary"),
        (b"a\0b", 1, 100, "file appears to be binary"),
        (nul_at_the_end, 0, 9000, "file appears to be binary"),
        (b"a\xffb", 0, 100, "file is not valid UTF-8"),
        (b"\x80a", 0, 100, "file is not valid UTF-8"),
        (b"a\xd0", 0, 100, "file is not valid UTF-8"),
        (b"a\xd0", 0, 2, "file is not valid UTF-8"),
        (b"a\x80", 1, 100, "file is not valid UTF-8"),
    ] {
        let path = program.folder.put("file", bytes);
        let args = json!({"path": path, "offset": offset, "max_bytes": max_bytes});
        let refused = program.ask("read_file", args).unwrap_err();
        assert_eq!(refused, format!("{problem}: {path}"));
    }
}

#[test]
fn a_path_can_be_relative_to_a_folder_and_lead_through_links() {
    let mut program = Program::start();
    program.folder.put("home/file", "in home");
    program.folder.link("home", "link");
    program.folder.link("link/file", "file");
    let home = program.folder.path("home");
    for args in [
        json!({"path": "file"}),
        json!({"path": "file", "cwd": ""}),
        json!({"path": "file", "cwd": home}),
        json!({"path": program.folder.path("link/file"), "cwd": "/elsewhere"}),
    ] {
        assert_eq!(program.ask("read_file", args).unwrap(), "in home");
    }
    let elsewhere = json!({"path": "file", "cwd": "/elsewhere"});
    assert_eq!(
        program.ask("read_file", elsewhere).unwrap_err(),
        "file not found: /elsewhere/file"
    );
}

/// Reading a pipe or a device may never end.
#[test]
fn only_files_are_read() {
    let mut program = Program::start();
    let folder = &program.folder;
    folder.pipe("pipe");
    folder.link("/dev/null", "device");
    folder.link("nowhere", "dangling");
    let _socket = UnixListener::bind(folder.path("socket")).unwrap();
    set_permissions(folder.put("locked", "secret"), Permissions::from_mode(0o0)).unwrap();
    for (path, problem) in [
        ("home", "path is a directory"),
        ("pipe", "path is not a regular file"),
        ("device", "path is not a regular file"),
        ("/dev/random", "path is not a regular file"),
        ("socket", "path is not a regular file"),
        ("dangling", "file not found"),
        ("none", "file not found"),
    ] {
        for operation in ["read_file", "read_image"] {
            let refused = program.ask(operation, json!({"path": path}));
            assert_eq!(refused.unwrap_err(), format!("{problem}: {path}"));
        }
    }
    for operation in ["read_file", "read_image"] {
        assert_eq!(
            program
                .ask(operation, json!({"path": "locked"}))
                .unwrap_err(),
            "io error reading locked: Permission denied (os error 13)"
        );
    }
}

#[test]
fn a_call_must_say_what_to_read() {
    let mut program = Program::start();
    for (args, problem) in [
        (json!("file"), "args must be a JSON object"),
        (json!({}), "missing required string field `path`"),
        (json!({"path": 1}), "missing required string field `path`"),
        (json!({"path": ""}), "`path` must be non-empty"),
        (
            json!({"path": "f", "offset": -1}),
            "`offset` must be a non-negative integer",
        ),
        (
            json!({"path": "f", "offset": "1"}),
            "`offset` must be an integer",
        ),
        (
            json!({"path": "f", "max_bytes": 1.5}),
            "`max_bytes` must be a positive integer",
        ),
        (
            json!({"path": "f", "max_bytes": 0}),
            "`max_bytes` must be a positive integer",
        ),
        (
            json!({"path": "f", "max_bytes": null}),
            "`max_bytes` must be an integer",
        ),
        (
            json!({"path": "f", "max_bytes": 10001}),
            "`max_bytes` must not exceed the configured maximum of 10000 bytes (requested 10001)",
        ),
    ] {
        let refused = program.ask("read_file", args).unwrap_err();
        assert_eq!(
            refused,
            format!("invalid args for tool `read_file`: {problem}")
        );
    }
}
