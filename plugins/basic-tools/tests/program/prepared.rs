//! Writes in two steps. What the caller has allowed is one file, so nothing that happens in
//! between may lead the write to another one.

use std::collections::HashSet;
use std::fs::{hard_link, symlink_metadata};
use std::os::unix::net::UnixListener;

use serde_json::{json, Value};

use crate::program::{Folder, Program};

impl Program {
    fn prepare_in(&mut self, cwd: &Value, id: &str, args: Value) -> Result<Value, String> {
        self.say(json!({"id": id, "operation": "write.prepare", "cwd": cwd, "args": args}));
        self.hear_answer(id)
    }

    /// Gives the handle.
    pub(crate) fn prepare(&mut self, id: &str, args: Value) -> Result<Value, String> {
        let cwd = self.folder.path("").into();
        self.prepare_in(&cwd, id, args)
            .map(|mut prepared| prepared["handle"].take())
    }

    pub(crate) fn execute(
        &mut self,
        id: &str,
        handle: Value,
        args: Value,
    ) -> Result<Value, String> {
        self.say(json!({"id": id, "operation": "write.execute", "handle": handle, "args": args}));
        self.hear_answer(id)
    }

    fn discard(&mut self, id: &str) {
        self.say(json!({"id": id, "operation": "write.discard"}));
    }
}

fn whole(path: &str) -> Value {
    json!({"path": path, "new_string": "now"})
}

fn bad(problem: &str) -> String {
    format!("invalid args for tool `write_file`: {problem}")
}

#[test]
fn a_write_needs_a_handle_which_is_good_for_one_try() {
    let mut program = Program::start_prepared();
    let refused = program.ask("write_file", whole("file"));
    assert_eq!(refused.unwrap_err(), "write_file requires a prepared write");

    let handles = ["a", "b", "c", "d", "e"].map(|id| program.prepare(id, whole("file")).unwrap());
    assert_eq!(HashSet::from(handles.each_ref()).len(), handles.len());
    let [a, b, c, d, e] = handles;
    program.discard("d");
    let none = bad("write preparation unavailable");
    let mismatch = bad("write preparation handle mismatch");
    for (id, handle, problem) in [
        ("other", &a, &none),
        ("a", &b, &mismatch),
        ("a", &a, &none),
        ("b", &Value::Null, &mismatch),
        ("b", &b, &none),
        ("d", &d, &none),
    ] {
        let refused = program.execute(id, handle.clone(), whole("file"));
        assert_eq!(&refused.unwrap_err(), problem, "{id}");
    }
    let nonsense = program.execute("c", c.clone(), json!({"path": "file"}));
    assert!(nonsense.is_err());
    let refused = program.execute("c", c, whole("file"));
    assert_eq!(refused.unwrap_err(), none);
    assert_eq!(program.folder.get("file"), None);

    let wrote = program.execute("e", e.clone(), whole("file"));
    assert_eq!(wrote.unwrap(), "wrote 3 bytes to file");
    assert_eq!(program.folder.text("file"), "now");
    program.folder.put("file", "later");
    let refused = program.execute("e", e, whole("file"));
    assert_eq!(refused.unwrap_err(), none);
    assert_eq!(program.folder.text("file"), "later");
}

/// The texts can be edited together with the answer. The question was about the rest.
#[test]
fn only_the_texts_can_change_after_the_question() {
    let mut program = Program::start_prepared();
    let edit = json!({"path": "file", "old_string": "a", "new_string": "b"});
    let absolute = whole(&program.folder.path("file"));
    for (asked, done, what) in [
        (whole("file"), whole("other"), "destination"),
        (whole("file"), absolute, "destination"),
        (whole("file"), edit.clone(), "operation"),
        (edit.clone(), whole("file"), "operation"),
    ] {
        program.folder.put("file", "abc");
        let handle = program.prepare("1", asked).unwrap();
        let refused = program.execute("1", handle, done).unwrap_err();
        assert_eq!(
            refused,
            bad(&format!("approved write {what} cannot be edited"))
        );
        assert_eq!(program.folder.text("file"), "abc");
        assert_eq!(program.folder.get("other"), None);
    }
    let handle = program.prepare("1", edit).unwrap();
    let other = json!({"path": "file", "old_string": "bc", "new_string": "d"});
    program.execute("1", handle, other).unwrap();
    assert_eq!(program.folder.text("file"), "ad");
}

/// The caller decides about the resolved path.
#[test]
fn a_path_is_resolved_as_the_system_does_it() {
    let mut program = Program::start_prepared();
    let folder = &program.folder;
    folder.put("file", "before");
    folder.put("home/file", "before");
    folder.mkdir("outside");
    folder.mkdir("outside/nested");
    folder.link("file", "link");
    folder.link("outside/nested", "folder");
    let cwd = folder.path("").into();
    for (path, resolved) in [
        ("file", "file"),
        ("link", "file"),
        ("./home//../file", "file"),
        ("folder/new", "outside/nested/new"),
        ("folder/../new", "outside/new"),
        (&folder.path("folder/../other"), "outside/other"),
        ("~/file", "home/file"),
        ("~//new", "home/new"),
        ("~other", "~other"),
    ] {
        let before = program.folder.get(resolved);
        let mut prepared = program.prepare_in(&cwd, "1", whole(path)).unwrap();
        assert_eq!(prepared["resolved"], program.folder.path(resolved));
        assert_eq!(program.folder.get(resolved), before, "not yet written");
        let wrote = program.execute("1", prepared["handle"].take(), whole(path));
        assert_eq!(wrote.unwrap(), format!("wrote 3 bytes to {path}"));
        assert_eq!(program.folder.text(resolved), "now");
    }
    let link = symlink_metadata(program.folder.path("link")).unwrap();
    assert!(link.is_symlink());
}

#[test]
fn only_a_file_or_a_missing_one_in_an_existing_folder_can_be_written() {
    let mut program = Program::start_prepared();
    let folder = &program.folder;
    folder.put("file", "text");
    folder.pipe("pipe");
    folder.link("nowhere", "dangling");
    folder.link("loop", "loop");
    folder.link("/dev/null", "device");
    let _socket = UnixListener::bind(folder.path("socket")).unwrap();
    let missing = "No such file or directory";
    let no_name = "expected a final file name";
    let not_regular = "prepared writes require a regular file";
    for (path, problem) in [
        ("none/file", missing),
        ("dangling/file", missing),
        (
            "dangling",
            "prepared write target changed or is not a regular file",
        ),
        ("loop", "Too many levels of symbolic links"),
        ("loop/file", "Too many levels of symbolic links"),
        ("file/file", "Not a directory"),
        ("none/", no_name),
        ("none/.", no_name),
        ("none/..", no_name),
        (".", not_regular),
        ("~", not_regular),
        ("home", not_regular),
        ("pipe", not_regular),
        ("socket", not_regular),
        ("device", not_regular),
    ] {
        let refused = program.prepare("1", whole(path)).unwrap_err();
        let expected = format!("io error reading {path}: {problem}");
        assert!(refused.starts_with(&expected), "{refused}");
    }
    let too_long = bad("prepared write path exceeds the native path limit");
    let refused = program.prepare("1", whole(&"./".repeat(2048)));
    assert_eq!(refused.unwrap_err(), too_long);
    assert!(program.prepare("1", whole("nul\0name")).is_err());
    let edit = json!({"path": "none", "old_string": "a", "new_string": "b"});
    let refused = program.prepare("1", edit).unwrap_err();
    assert_eq!(refused, "file not found: none");
    for cwd in [json!(null), json!("home"), json!("")] {
        let refused = program.prepare_in(&cwd, "1", whole("file"));
        assert_eq!(
            refused.unwrap_err(),
            bad("write preparation requires an absolute launch cwd")
        );
    }
    let mut program = Program::start_prepared_at("home");
    let refused = program.prepare("1", whole("~/file"));
    assert_eq!(
        refused.unwrap_err(),
        bad("the supplied launch cwd or home must be absolute")
    );
}

type Change = fn(&Folder);

/// Between the two steps a change happens to the folder `d`, to `d/file` in it, to `d/new`,
/// which isn't there yet, or to the links `alias`, to `d`, and `direct`, to `d/file`.
#[test]
fn a_write_reaches_only_the_file_that_was_asked_about() {
    const FILE: &[&str] = &["d/file", "alias/file", "direct"];
    const NEW: &[&str] = &["d/new", "alias/new"];
    // Each with the paths that are still written.
    let changes: [(&str, Change, &[&[&str]]); 17] = [
        ("nothing", |_| {}, &[FILE, NEW]),
        (
            "the file has another text",
            |folder| drop(folder.put("d/file", "text and more")),
            &[FILE, NEW],
        ),
        (
            "the folder is a link to elsewhere",
            |folder| {
                folder.mv("d", "moved");
                folder.link("outside", "d");
            },
            &[],
        ),
        (
            "the folder is a link to itself",
            |folder| {
                folder.mv("d", "moved");
                folder.link("moved", "d");
            },
            &[],
        ),
        (
            "the folder is another one",
            |folder| {
                folder.mv("d", "moved");
                folder.mkdir("d");
                folder.put("d/file", "text");
            },
            &[],
        ),
        (
            "the folder is another one with the same file",
            |folder| {
                folder.mv("d", "moved");
                folder.mkdir("d");
                hard_link(folder.path("moved/file"), folder.path("d/file")).unwrap();
            },
            &[],
        ),
        (
            "the file is another one",
            |folder| {
                folder.mv("d/file", "moved");
                folder.put("d/file", "text");
            },
            &[NEW],
        ),
        ("the file is gone", |folder| folder.rm("d/file"), &[NEW]),
        (
            "the file is a link to elsewhere",
            |folder| {
                folder.rm("d/file");
                folder.link("../outside/file", "d/file");
            },
            &[NEW],
        ),
        (
            "the file is a link to itself",
            |folder| {
                folder.mv("d/file", "moved");
                folder.link("../moved", "d/file");
            },
            &[NEW],
        ),
        (
            "the file is a pipe",
            |folder| {
                folder.rm("d/file");
                folder.pipe("d/file");
            },
            &[NEW],
        ),
        (
            "`alias` leads elsewhere",
            |folder| {
                folder.rm("alias");
                folder.link("outside", "alias");
            },
            &[&["d/file", "direct", "d/new"]],
        ),
        (
            "`direct` leads elsewhere",
            |folder| {
                folder.rm("direct");
                folder.link("outside/file", "direct");
            },
            &[&["d/file", "alias/file"], NEW],
        ),
        (
            "`direct` leads to another name of the file",
            |folder| {
                hard_link(folder.path("d/file"), folder.path("d/second")).unwrap();
                folder.rm("direct");
                folder.link("d/second", "direct");
            },
            &[&["d/file", "alias/file"], NEW],
        ),
        (
            "the new file is there",
            |folder| drop(folder.put("d/new", "text")),
            &[FILE],
        ),
        (
            "the new file is a link to elsewhere",
            |folder| folder.link("../outside/file", "d/new"),
            &[FILE],
        ),
        (
            "the new file is a link to nothing",
            |folder| folder.link("../outside/new", "d/new"),
            &[FILE],
        ),
    ];
    for (name, change, written) in changes {
        for path in FILE.iter().chain(NEW) {
            let mut program = Program::start_prepared();
            let folder = &program.folder;
            folder.mkdir("d");
            folder.put("d/file", "text");
            folder.mkdir("outside");
            folder.put("outside/file", "text");
            folder.link("d", "alias");
            folder.link("d/file", "direct");
            let handle = program.prepare("1", whole(path)).unwrap();
            change(&program.folder);
            let texts = |folder: &Folder| {
                [
                    "d/file",
                    "d/new",
                    "moved",
                    "moved/file",
                    "moved/new",
                    "outside/file",
                    "outside/new",
                ]
                .map(|file| folder.get(file))
            };
            let before = texts(&program.folder);
            let answer = program.execute("1", handle, whole(path));
            if written.concat().contains(path) {
                answer.unwrap();
                assert_eq!(program.folder.text(path), "now", "{path}: {name}");
                assert_eq!(program.folder.text("outside/file"), "text");
            } else {
                assert!(answer.is_err(), "{path}: {name}");
                assert_eq!(texts(&program.folder), before, "{path}: {name}");
            }
        }
    }
}

#[test]
fn a_change_is_made_in_memory_so_its_size_is_limited() {
    const MOST: usize = 16 * 1024 * 1024;
    let mut program = Program::start_prepared();
    let edit = |new: String| json!({"path": "file", "old_string": "old", "new_string": new});
    let too_large = "file too large (16777217 bytes; cap is 16777216 bytes): file";
    for (size, new, problem) in [
        (MOST, 3, None),
        (MOST + 1, 3, Some(too_large.to_owned())),
        (4, 2 * MOST - 1, None),
        (
            4,
            2 * MOST,
            Some(bad("prepared edit replacement exceeds the byte limit")),
        ),
    ] {
        let before = "old".to_owned() + &"x".repeat(size - 3);
        program.folder.put("file", &before);
        let handle = program.prepare("1", edit("n".into())).unwrap();
        let answer = program.execute("1", handle, edit("n".repeat(new)));
        assert_eq!(answer.err(), problem);
        assert_eq!(program.folder.text("file") == before, problem.is_some());
    }
}

#[test]
fn only_so_many_are_held_open() {
    let mut program = Program::start_prepared();
    for id in 0..16 {
        program.prepare(&id.to_string(), whole("file")).unwrap();
    }
    let too_long = "x".repeat(1025);
    for (id, problem) in [
        ("3", "duplicate write preparation"),
        ("more", "write preparation limit reached"),
        (&too_long, "write preparation id exceeds the byte limit"),
    ] {
        let refused = program.prepare(id, whole("file"));
        assert_eq!(refused.unwrap_err(), bad(problem));
    }
    program.discard("3");
    program.prepare("more", whole("file")).unwrap();
}

/// A later one can need what an earlier one writes. Discarding comes too late for them.
#[test]
fn writes_happen_in_the_order_of_their_requests() {
    let mut program = Program::start_prepared();
    program.folder.put("file", "0");
    let step = |n: usize| {
        let (old, new) = (n.to_string(), (n + 1).to_string());
        json!({"path": "file", "old_string": old, "new_string": new})
    };
    let handles: Vec<_> = (0..9)
        .map(|n| program.prepare(&n.to_string(), step(n)).unwrap())
        .collect();
    for (n, handle) in handles.iter().enumerate() {
        let (id, args) = (n.to_string(), step(n));
        program
            .say(json!({"id": id, "operation": "write.execute", "handle": handle, "args": args}));
        program.discard(&id);
    }
    for n in 0..9 {
        let answer = program.hear_answer(&n.to_string()).unwrap();
        assert_eq!(answer, "edited file; changed 1 line(s), byte delta 0");
    }
    assert_eq!(program.folder.text("file"), "9");
}
