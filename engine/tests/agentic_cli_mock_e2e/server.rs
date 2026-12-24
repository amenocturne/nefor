use super::{deadline, example_command, isolated_example, run, successful_turn};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
};

pub(super) fn bodies(text: &str) -> Vec<Value> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let row: Value = serde_json::from_str(line).unwrap();
            let payload = row["payload"].as_str()?;
            let envelope: Value = serde_json::from_str(payload).unwrap();
            Some(envelope["body"].clone())
        })
        .collect()
}
fn ended(dir: &Path, id: &str) -> Vec<Value> {
    let rows =
        bodies(&fs::read_to_string(dir.join(format!("data/nefor/sessions/{id}.jsonl"))).unwrap());
    let end = rows.last().unwrap();
    assert_eq!(end["kind"], "sessions.session_end");
    assert_eq!(end["session_id"], id);
    rows
}
fn start(dir: &Path, args: &[&str]) -> Child {
    example_command(dir, args, &[])
        .stdin(Stdio::piped())
        .stderr(Stdio::from(
            fs::File::create(dir.join("exec.stderr")).unwrap(),
        ))
        .spawn()
        .unwrap()
}
fn frame(input: &mut impl BufRead) -> Value {
    let mut line = String::new();
    assert_ne!(
        input.read_line(&mut line).unwrap(),
        0,
        "unexpected frontend EOF"
    );
    serde_json::from_str(&line).unwrap()
}
fn turn(input: &mut impl BufRead) -> Value {
    deadline::waiting_for("live turn_finished");
    loop {
        let event = frame(input);
        if event["type"] == "turn_finished" {
            assert!(!event["request_id"].as_str().unwrap().is_empty());
            return event;
        }
    }
}
fn stop(child: &mut Child, mut input: impl Write, output: &mut impl BufRead) {
    writeln!(input, "{}", json!({"type":"stop"})).unwrap();
    drop(input);
    for line in output.lines() {
        let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
        assert_ne!(event["type"], "turn_finished");
    }
    assert_eq!(child.wait().unwrap().code(), Some(0));
}
#[test]
fn server_survives_bad_input_and_failed_turn_then_resumes_last() {
    if deadline::supervise() {
        return;
    }
    let dir = isolated_example("server-stdin-");
    fs::write(dir.join("answer"), "obsolete contents").unwrap();
    let mut child = start(&dir, &["exec", "--json", "-o", "answer"]);
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    writeln!(input, "not json").unwrap();
    writeln!(input, "{}", json!({"type":"prompt","text":"fail"})).unwrap();
    let failed = turn(&mut output);
    assert_eq!(failed["status"], "error");
    assert!(failed["error"].is_object());
    writeln!(input, "{}", json!({"type":"prompt","text":"hello"})).unwrap();
    let answer = turn(&mut output);
    assert_eq!(answer["answer"], "hello");
    assert_ne!(answer["request_id"], failed["request_id"]);
    stop(&mut child, input, &mut output);
    assert_eq!(
        fs::read_to_string(dir.join("answer")).unwrap().trim_end(),
        "hello"
    );
    let persisted = super::accepted_session_text(&dir, "hello");
    let rows = bodies(&persisted);
    let end = rows.last().unwrap();
    assert_eq!(end["kind"], "sessions.session_end");
    for event in [&failed, &answer] {
        assert_eq!(
            rows.iter()
                .filter(|row| row["kind"] == "agentic_loop.request_completed"
                    && row["request_id"] == event["request_id"]
                    && row["status"] == event["status"])
                .count(),
            1
        );
    }
    let resumed = successful_turn(&run(
        &dir,
        &["exec", "--json", "--one-shot", "resume", "--last", "hello"],
    ));
    assert_eq!(resumed["session_id"], end["session_id"]);
    assert_ne!(resumed["request_id"], failed["request_id"]);
    assert_eq!(resumed["answer"], "hello");
    assert_eq!(
        ended(&dir, end["session_id"].as_str().unwrap())
            .iter()
            .filter(|row| row["kind"] == "chat.input.submit")
            .count(),
        3
    );
}
#[test]
fn every_resume_adds_the_same_small_rows() {
    if deadline::supervise() {
        return;
    }
    let dir = isolated_example("server-reopened-");
    let first = successful_turn(&run(&dir, &["exec", "--json", "--one-shot", "hello"]));
    let id = first["session_id"].as_str().unwrap();
    let path = dir.join(format!("data/nefor/sessions/{id}.jsonl"));
    let mut saved = fs::read_to_string(&path).unwrap().len();
    let mut openings = Vec::new();
    for _ in 0..3 {
        let resumed = successful_turn(&run(
            &dir,
            &["exec", "--json", "--one-shot", "resume", id, "hello"],
        ));
        assert_eq!(resumed["answer"], "hello");
        let journal = fs::read_to_string(&path).unwrap();
        let added = &journal[saved..];
        saved = journal.len();
        let longest = added.lines().max_by_key(|line| line.len()).unwrap();
        // The compiled lead program is about ten times this.
        assert!(
            longest.len() < 64 * 1024,
            "a resume saved a {} byte row: {}",
            longest.len(),
            &longest[..200]
        );
        let mut kinds = std::collections::BTreeMap::new();
        for line in added.lines() {
            let row: Value = serde_json::from_str(line).unwrap();
            let envelope: Value = serde_json::from_str(row["payload"].as_str().unwrap()).unwrap();
            *kinds
                .entry(envelope["body"]["kind"].as_str().unwrap().to_owned())
                .or_insert(0) += 1;
        }
        for loss in [
            "agentic_loop.mag_lost",
            "agentic_loop.capability_lost",
            "agentic_loop.interrupt_workflows",
        ] {
            assert!(!kinds.contains_key(loss), "{loss} on clean shutdown");
        }
        openings.push(kinds);
    }
    assert_eq!(openings[0], openings[1]);
    assert_eq!(openings[0], openings[2]);
}

#[test]
fn server_eof_is_not_shutdown_and_signals_persist_end() {
    if deadline::supervise() {
        return;
    }
    for (signal, code) in [("-INT", 130), ("-TERM", 143), ("-HUP", 129)] {
        let dir = isolated_example("server-signal-");
        let mut child = start(&dir, &["exec", "--json", "hello"]);
        drop(child.stdin.take());
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let answer = turn(&mut output);
        assert_eq!(answer["answer"], "hello");
        assert!(Command::new("/bin/kill")
            .arg(signal)
            .arg(child.id().to_string())
            .status()
            .unwrap()
            .success());
        std::io::copy(&mut output, &mut std::io::sink()).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(code));
        let rows = bodies(&super::accepted_session_text(&dir, "hello"));
        assert_eq!(rows.last().unwrap()["kind"], "sessions.session_end");
        assert!(rows
            .iter()
            .any(|e| e["kind"] == "agentic_loop.request_completed"
                && e["request_id"] == answer["request_id"]));
    }
}
#[test]
fn server_socket_starts_with_projection_then_live_turn() {
    if deadline::supervise() {
        return;
    }
    let dir = isolated_example("server-socket-");
    let mut child = start(
        &dir,
        &["exec", "--json", "--control-socket", "ctl", "hello"],
    );
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let first = turn(&mut output);
    let mut socket = std::os::unix::net::UnixStream::connect(dir.join("ctl")).unwrap();
    let mut feed = BufReader::new(socket.try_clone().unwrap());
    let snapshot = frame(&mut feed);
    assert_eq!(snapshot["type"], "projection");
    assert!(snapshot["state"].to_string().contains("hello"));
    writeln!(socket, "{}", json!({"type":"prompt","text":"hello"})).unwrap();
    let next = turn(&mut feed);
    assert_ne!(next["request_id"], first["request_id"]);
    assert_eq!(turn(&mut output), next);
    deadline::waiting_for("socket shutdown");
    std::thread::scope(|scope| {
        scope.spawn(|| std::io::copy(&mut feed, &mut std::io::sink()).unwrap());
        stop(&mut child, socket, &mut output);
    });
}

#[test]
fn server_output_failure_still_flushes() {
    if deadline::supervise() {
        return;
    }
    let dir = isolated_example("server-output-");
    fs::create_dir(dir.join("answers")).unwrap();
    let mut child = start(&dir, &["exec", "--json", "-o", "answers/last"]);
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    deadline::waiting_for("ready");
    assert_eq!(frame(&mut output)["type"], "ready");
    fs::remove_dir(dir.join("answers")).unwrap();
    writeln!(input, "{}", json!({"type":"prompt","text":"hello"})).unwrap();
    let answer = turn(&mut output);
    assert_eq!(answer["answer"], "hello");
    let tail: Vec<Value> = output
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect();
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert!(tail.iter().any(|e| e["type"] == "flushed"));
    ended(&dir, answer["session_id"].as_str().unwrap());
}

#[test]
fn server_displays_compaction_refusal_and_unavailable_usage() {
    if deadline::supervise() {
        return;
    }
    let dir = isolated_example("server-commands-");
    let mut child = start(&dir, &["exec", "--json", "--screen"]);
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    for (command, reply) in [("compact", "nothing to compact"), ("usage", "Unavailable:")] {
        deadline::waiting_for(reply);
        writeln!(input, "{}", json!({"type":command})).unwrap();
        loop {
            let event = frame(&mut output);
            assert_ne!(event["type"], "turn_finished");
            assert_ne!(event["kind"], "frontend_error", "{event}");
            if event.to_string().contains(reply) {
                break;
            }
        }
    }
    stop(&mut child, input, &mut output);
}
