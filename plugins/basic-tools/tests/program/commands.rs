//! `process.exec` and `shell.script`.

use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::program::{wait_for, Program};

/// Until the file `go` is there. It ends by itself if the test doesn't come to that.
const WAIT_FOR_GO: &str = "for i in $(seq 3000); do [ -e go ] && break; sleep 0.01; done";

/// Whether the process is there and not a zombie.
pub(crate) fn is_alive(pid: &str) -> bool {
    let status = Command::new("ps")
        .args(["-o", "stat=", "-p", pid.trim()])
        .output();
    let status = status.unwrap().stdout;
    !matches!(status.trim_ascii_start().first(), None | Some(b'Z'))
}

fn ended(stdout: &str, stderr: &str, code: i32) -> Value {
    json!({"stdout": stdout, "stderr": stderr, "termination": {"kind": "code", "code": code}})
}

fn timed_out(stdout: &str, stderr: &str, milliseconds: u64) -> Value {
    json!({"stdout": stdout, "stderr": stderr,
        "termination": {"kind": "timeout", "milliseconds": milliseconds}})
}

#[test]
fn a_program_gets_its_arguments_as_they_are_and_its_failure_is_a_result() {
    let mut program = Program::start();
    let cwd = program.folder.path("home");
    let script = "printf '%s|%s|' \"$@\"; pwd; printf err >&2; exit 7";
    let args = json!({"argv": ["/bin/sh", "-c", script, "sh", "a  $b", ""], "cwd": cwd,
        "timeout": {"present": true, "milliseconds": 30000}});
    assert_eq!(
        program.ask("process.exec", args).unwrap(),
        ended(&format!("a  $b||{cwd}\n"), "err", 7)
    );
    // Its input is empty, and the program's own is not touched.
    assert_eq!(
        program.run("cat; echo $0").unwrap(),
        ended("/bin/sh\n", "", 0)
    );
    assert_eq!(
        program.run("printf x; kill -TERM $$").unwrap(),
        json!({"stdout": "x", "stderr": "", "termination": {"kind": "signal", "signal": 15}})
    );
}

#[test]
fn a_command_that_cannot_start_says_why() {
    let mut program = Program::start();
    let file = program.folder.put("file", "");
    let none = program.folder.path("none");
    let no_timeout = json!({"present": false, "milliseconds": 0});
    for cwd in [&none, &file] {
        for argv in ["/bin/sh", "/no/program"] {
            let args = json!({"argv": [argv], "cwd": cwd, "timeout": no_timeout});
            assert_eq!(
                program.ask("process.exec", args).unwrap_err(),
                format!("cannot run `{argv}`: there is no folder `{cwd}` to run it in")
            );
        }
    }
    let args = json!({"argv": ["/no/program"], "cwd": "/", "timeout": no_timeout});
    assert_eq!(
        program.ask("process.exec", args).unwrap_err(),
        "failed to spawn process `/no/program`: No such file or directory (os error 2)"
    );
}

#[test]
fn a_call_must_say_what_to_run_and_where_and_how_long() {
    let mut program = Program::start();
    let timeout = |present, milliseconds| json!({"timeout": {"present": present, "milliseconds": milliseconds}});
    let no_program = "`argv` must be non-empty and `argv[0]` must name an executable";
    let no_script = "missing required non-empty string field `script`";
    let no_cwd = "missing required non-empty string field `cwd`";
    let no_length = "`timeout.milliseconds` must be a non-negative integer";
    for (operation, changes, problem) in [
        (
            "process.exec",
            json!({"argv": "ls"}),
            "missing required array field `argv`",
        ),
        (
            "process.exec",
            json!({"argv": ["ls", 1]}),
            "every `argv` item must be a string",
        ),
        ("process.exec", json!({"argv": []}), no_program),
        ("process.exec", json!({"argv": ["", "x"]}), no_program),
        ("shell.script", json!({"script": ""}), no_script),
        ("shell.script", json!({"script": 1}), no_script),
        ("shell.script", json!({"cwd": ""}), no_cwd),
        ("process.exec", json!({"cwd": null}), no_cwd),
        (
            "shell.script",
            json!({"timeout": 5}),
            "`timeout` must be an object",
        ),
        (
            "shell.script",
            timeout(json!(1), json!(5)),
            "`timeout.present` must be a boolean",
        ),
        ("shell.script", timeout(json!(true), json!(-5)), no_length),
        (
            "shell.script",
            timeout(json!(true), json!(0)),
            "`timeout.milliseconds` must be positive when `timeout.present` is true",
        ),
        (
            "process.exec",
            timeout(json!(false), json!(5)),
            "`timeout.milliseconds` must be 0 when `timeout.present` is false",
        ),
    ] {
        let mut args = json!({"argv": ["ls"], "script": "ls", "cwd": "/",
            "timeout": {"present": false, "milliseconds": 0}});
        let changes = changes.as_object().unwrap().clone();
        args.as_object_mut().unwrap().extend(changes);
        assert_eq!(
            program.ask(operation, args).unwrap_err(),
            format!("invalid args for tool `{operation}`: {problem}")
        );
    }
    for operation in ["process.exec", "shell.script"] {
        let expected = format!("invalid args for tool `{operation}`: args must be a JSON object");
        assert_eq!(program.ask(operation, json!([])).unwrap_err(), expected);
    }
    let args = json!({"script": "ls", "cwd": "/"});
    assert_eq!(
        program.ask("shell.script", args).unwrap_err(),
        "invalid args for tool `shell.script`: missing required object field `timeout`"
    );
}

#[test]
fn what_is_printed_shows_before_the_end_and_characters_are_not_torn() {
    let mut program = Program::start();
    let end = r"printf '\226\377\342\202'; printf '\360\237' >&2";
    let script = format!(r"printf 'a\320'; {WAIT_FOR_GO}; {end}");
    program.start_script("1", &script, 0);
    assert_eq!(
        program.hear().unwrap(),
        json!({"id": "1", "stream": "stdout", "text": "a", "skipped_bytes": 0})
    );
    program.folder.put("go", "");
    let (streamed, answer) = program.hear_all("1");
    let live = |name| -> String {
        let lines = streamed.iter().filter(|line| line["stream"] == name);
        lines.map(|line| line["text"].as_str().unwrap()).collect()
    };
    assert_eq!(live("stdout"), "Ж\u{fffd}\u{fffd}");
    assert_eq!(live("stderr"), "\u{fffd}");
    assert_eq!(answer.unwrap(), ended("aЖ\u{fffd}\u{fffd}", "\u{fffd}", 0));
}

/// Such as the log of a phone. The live text keeps its pace, and the result its size.
#[test]
fn a_flood_of_output_is_shortened() {
    let mut program = Program::start();
    let started = Instant::now();
    let script = "yes 123456789 | head -c 50000000 | tee /dev/stderr; printf END";
    program.start_script("flood", script, 0);
    let (streamed, answer) = program.hear_all("flood");
    let ticks = started.elapsed().as_millis() / 200;
    assert!(
        streamed.len() as u128 <= 2 * (ticks + 2),
        "{}",
        streamed.len()
    );

    let mut shown = 0;
    for line in streamed.iter().filter(|line| line["stream"] == "stdout") {
        let skipped = line["skipped_bytes"].as_u64().unwrap();
        let mut text = line["text"].as_str().unwrap();
        if skipped > 0 {
            let note = format!("[... {skipped} bytes skipped in live output ...]\n");
            text = text.strip_prefix(&note).unwrap();
        }
        assert!(text.len() <= 16 * 1024);
        shown += skipped + text.len() as u64;
    }
    assert_eq!(shown, 50_000_003);

    let answer = answer.unwrap();
    let edge = "123456789\n".repeat(52429);
    let start = &edge[..512 * 1024];
    let end = |last: &str| (edge.clone() + last)[edge.len() + last.len() - 512 * 1024..].to_owned();
    let expected = |omitted, last| {
        format!(
            "{start}\n[... {omitted} bytes of output omitted ...]\n{}",
            end(last)
        )
    };
    assert!(answer["stdout"] == expected(50_000_003 - 1024 * 1024, "END"));
    assert!(answer["stderr"] == expected(50_000_000 - 1024 * 1024, ""));

    let whole = program.run("yes 123456789 | head -c 1048576").unwrap();
    assert_eq!(whole["stdout"].as_str().unwrap().len(), 1024 * 1024);
}

/// Also with a full pipe, and while something that it started keeps its output open.
#[test]
fn a_command_is_over_when_its_program_is_and_all_that_it_printed_is_there() {
    let mut program = Program::start();
    let started = Instant::now();
    let script = "sleep 60 & echo $! >pid; yes 123456789 | head -c 60000; printf END";
    let answer = program.run(script).unwrap();
    assert!(started.elapsed() < Duration::from_secs(20));
    let expected = "123456789\n".repeat(6000) + "END";
    assert!(answer == ended(&expected, "", 0));
    let sleeping = program.folder.text("pid");
    assert!(is_alive(&sleeping), "it has not been stopped");
    Command::new("kill").arg(sleeping.trim()).status().unwrap();
}

/// A `sleep` with a process group of its own, which writes the file `pid` once it has left the
/// group of the command. It still holds the output open. The `set -m` of a shell would not do:
/// the shell and the new process both set the group, and when they do it at the same time on
/// macOS, one of them can fail, and the shell prints an error. `LC_ALL=C` keeps Perl from
/// complaining about a locale that it doesn't know.
const SLEEP_IN_ITS_OWN_GROUP: &str = "LC_ALL=C perl -e 'setpgrp or die $!; exec @ARGV' \
    /bin/sh -c 'echo $$ >w; mv w pid; exec sleep 60'";

#[test]
fn what_has_left_the_group_does_not_hold_up_the_end_of_a_stopped_command() {
    let mut program = Program::start();
    let script = format!("{SLEEP_IN_ITS_OWN_GROUP} & printf a; sleep 60");
    for timeout_ms in [0, 2000] {
        program.start_script("1", &script, timeout_ms);
        wait_for("the command", || program.folder.get("pid"));
        let sleeping = program.folder.text("pid");
        if timeout_ms == 0 {
            wait_for("its output", || {
                program.hear().filter(|line| line["text"] == "a")
            });
            program.cancel("1");
            assert_eq!(
                program.hear_answer("1").unwrap_err(),
                r#"process cancelled; partial stdout: "a"; partial stderr: """#
            );
        } else {
            assert_eq!(
                program.hear_answer("1").unwrap(),
                timed_out("a", "", timeout_ms)
            );
        }
        assert!(is_alive(&sleeping), "it is on its own");
        Command::new("kill").arg(sleeping.trim()).status().unwrap();
        program.folder.rm("pid");
    }
}

/// Scripts that go on until they are stopped, and what they have printed by then. Each writes
/// the processes to be stopped into the file `$pids` when it is ready.
const ENDLESS: [(&str, &str); 2] = [
    (
        "printf 'a\\342'; sleep 60 & echo $$ $! >w; mv w $pids; wait",
        "a\u{fffd}",
    ),
    (
        "trap '' TERM INT HUP; printf a; sleep 60 & echo $$ $! >w; mv w $pids; wait",
        "a",
    ),
];

/// Starts one of them, with a file and a folder of its own.
fn start_endless(program: &mut Program, id: &str, script: &str, timeout_ms: u64) {
    let script = format!("printf b >&2; pids=../{id}.pids; mkdir {id}; cd {id}; {script}");
    program.start_script(id, &script, timeout_ms);
}

fn check_stopped(program: &Program, id: &str) {
    for pid in program
        .folder
        .text(&format!("{id}.pids"))
        .split_whitespace()
    {
        wait_for("the end of a process", || (!is_alive(pid)).then_some(()));
    }
}

#[test]
fn a_cancelled_command_ends_with_all_it_has_started_and_keeps_what_it_printed() {
    let mut program = Program::start();
    for (index, (script, stdout)) in ENDLESS.into_iter().enumerate() {
        let id = index.to_string();
        start_endless(&mut program, &id, script, 0);
        wait_for("the command", || program.folder.get(&format!("{id}.pids")));
        program.cancel(&id);
        let error = program.hear_answer(&id).unwrap_err();
        assert_eq!(
            error,
            format!("process cancelled; partial stdout: {stdout:?}; partial stderr: \"b\"")
        );
        check_stopped(&program, &id);
        // It is over, so there is nothing to stop.
        program.cancel(&id);
    }
    program.cancel("none");
    assert_eq!(program.run("echo ok").unwrap(), ended("ok\n", "", 0));
}

/// All at once, since each needs time to print before it is stopped.
#[test]
fn a_command_that_runs_too_long_is_stopped_in_the_same_way() {
    let mut program = Program::start();
    for (index, (script, _)) in ENDLESS.into_iter().enumerate() {
        start_endless(&mut program, &index.to_string(), script, 5000);
    }
    let mut stopped = 0;
    while stopped < ENDLESS.len() {
        let line = program.hear().unwrap();
        if line.get("stream").is_some() {
            continue;
        }
        let id = line["id"].as_str().unwrap();
        let stdout = ENDLESS[id.parse::<usize>().unwrap()].1;
        assert_eq!(line["output"], timed_out(stdout, "b", 5000));
        check_stopped(&program, id);
        stopped += 1;
    }
}

/// Each time the group is killed at another point of its forks.
#[test]
fn children_that_are_just_being_started_are_stopped_too() {
    let mut program = Program::start();
    let script = "f() { i=0; while [ $i -lt 100 ]; do sleep 60 & i=$((i+1)); done; wait; }
        f & f & f & ps -o pgid= -p $$ >w; mv w pids; wait";
    for _ in 0..5 {
        program.start_script("1", script, 0);
        wait_for("the command", || program.folder.get("pids"));
        program.cancel("1");
        program.hear_answer("1").unwrap_err();
        let group = program.folder.text("pids");
        wait_for("the end of the group", || {
            let all = Command::new("ps").args(["-axo", "pgid=,stat="]).output();
            let all = String::from_utf8(all.unwrap().stdout).unwrap();
            let mut alive = all.lines().filter(|line| {
                let mut fields = line.split_whitespace();
                fields.next() == Some(group.trim()) && !fields.next().unwrap().starts_with('Z')
            });
            alive.next().is_none().then_some(())
        });
        program.folder.rm("pids");
    }
}

#[test]
fn a_slow_command_does_not_hold_up_others_and_ends_only_by_itself() {
    let mut program = Program::start();
    program.start_script("slow", &format!("{WAIT_FOR_GO}; exit 1"), 0);
    program.start_script("other", "sleep 60", 0);
    program.cancel("other");
    assert!(program.hear_answer("other").is_err());
    program.start_script("fast", "exit 2", 0);
    assert_eq!(program.hear_answer("fast").unwrap(), ended("", "", 2));
    program.folder.put("go", "");
    assert_eq!(program.hear_answer("slow").unwrap(), ended("", "", 1));
}
