//! What the program makes of its input, and how it ends.

use std::io::Write;
use std::process::Command;

use serde_json::json;

use crate::commands::is_alive;
use crate::program::{wait_for, Program};

#[test]
fn a_line_that_is_no_request_is_skipped() {
    let mut program = Program::start();
    for line in [
        "",
        "  ",
        "text",
        "[]",
        "{",
        "{}",
        r#"{"operation": "read_file", "args": {"path": "none"}}"#,
        r#"{"id": 1, "operation": "read_file"}"#,
        r#"{"operation": "capability.cancel"}"#,
        r#"{"id": "1", "operation": "capability.cancel"}"#,
    ] {
        program.say_bytes(format!("{line}\n").as_bytes());
    }
    let unknown = "request requires `operation` naming a basic-tools operation";
    for operation in ["none", "write.prepare", "write.execute", "write.discard"] {
        let refused = program.ask(operation, json!({}));
        assert_eq!(refused.unwrap_err(), unknown);
    }
    program.say(json!({"id": "2"}));
    assert_eq!(program.hear_answer("2").unwrap_err(), unknown);
}

/// The owner is gone or quits. Nobody hears how a command ended.
#[test]
fn commands_end_with_the_program() {
    type End = fn(&mut Program);
    let ends: [(End, bool); 4] = [
        (|program| program.input = None, true),
        (
            |program| {
                let pid = program.child.id().to_string();
                Command::new("kill").arg(pid).status().unwrap();
            },
            true,
        ),
        (
            |program| {
                let pid = program.child.id().to_string();
                Command::new("kill").args(["-INT", &pid]).status().unwrap();
            },
            true,
        ),
        (|program| program.say_bytes(b"\xff\n"), false),
    ];
    for (end, success) in ends {
        let mut program = Program::start();
        let background = program.run("sleep 60 >/dev/null 2>&1 & echo $!").unwrap();
        let script = "trap '' TERM; sleep 60 & echo $$ $! >w; mv w pids; wait";
        program.start_script("1", script, 0);
        let pids = wait_for("the command", || program.folder.get("pids"));
        end(&mut program);
        assert_eq!(program.exit_status().success(), success);
        assert_eq!(program.hear(), None);
        for pid in String::from_utf8(pids).unwrap().split_whitespace() {
            wait_for("the end of a process", || (!is_alive(pid)).then_some(()));
        }
        // It was left behind by a command that is over.
        let background = background["stdout"].as_str().unwrap().trim();
        assert!(is_alive(background));
        Command::new("kill").arg(background).status().unwrap();
    }
}

#[test]
fn the_program_ends_when_nobody_can_hear_it() {
    let mut program = Program::start();
    program.start_script("1", "sleep 60 & echo $$ $! >w; mv w pids; wait", 0);
    let pids = wait_for("the command", || program.folder.get("pids"));
    program.stop_hearing();
    let status = wait_for("the end of the program", || {
        // It notices when it says something.
        let _ = program
            .input
            .as_ref()
            .unwrap()
            .write_all(b"{\"id\": \"2\"}\n");
        program.child.try_wait().unwrap()
    });
    assert!(!status.success());
    for pid in String::from_utf8(pids).unwrap().split_whitespace() {
        wait_for("the end of a process", || (!is_alive(pid)).then_some(()));
    }
}

/// No file is left half written.
#[test]
fn a_write_that_has_begun_is_finished_before_the_program_ends() {
    let text = "x".repeat(30_000_000);
    let args = json!({"path": "file", "new_string": text});
    for in_two_steps in [false, true] {
        let mut program;
        if in_two_steps {
            program = Program::start_prepared();
            let handle = program.prepare("1", args.clone()).unwrap();
            program.say(
                json!({"id": "1", "operation": "write.execute", "handle": handle, "args": args}),
            );
        } else {
            program = Program::start();
            program.say(json!({"id": "1", "operation": "write_file", "args": args}));
        }
        // At once, while it still writes.
        let (answers, folder) = program.finish();
        let wrote = json!({"id": "1", "output": "wrote 30000000 bytes to file"});
        assert_eq!(answers, [wrote]);
        assert!(folder.text("file") == text);
    }
}
