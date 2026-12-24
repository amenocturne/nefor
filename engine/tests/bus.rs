//! The engine as its client meets it: commands go in at one end of a socket,
//! frames come out, and the programs are real ones.

use std::{
    collections::{HashMap, VecDeque},
    future::{pending, Future},
};

use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::{
        unix::{OwnedReadHalf, OwnedWriteHalf},
        UnixStream,
    },
    task::JoinHandle,
    time::{timeout, Duration},
};

const LIMIT: Duration = Duration::from_secs(20);

struct Client {
    frames: Lines<BufReader<OwnedReadHalf>>,
    commands: OwnedWriteHalf,
    engine: JoinHandle<i32>,
    /// Rows and observations that came before an answer.
    told: VecDeque<Value>,
}

impl Client {
    fn new() -> Self {
        Self::that_ends(pending())
    }

    fn that_ends(exit: impl Future<Output = i32> + Send + 'static) -> Self {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (frames, commands) = ours.into_split();
        Self {
            frames: BufReader::new(frames).lines(),
            commands,
            engine: tokio::spawn(nefor::serve(theirs, exit)),
            told: VecDeque::new(),
        }
    }

    /// A client that reads the log from its start.
    async fn reading() -> Self {
        let mut client = Self::new();
        client.ask(json!({"op":"read_from","position":1})).await;
        client
    }

    async fn send(&mut self, command: &Value) {
        let line = format!("{command}\n");
        self.commands.write_all(line.as_bytes()).await.unwrap();
    }

    async fn frame(&mut self) -> Option<Value> {
        let line = timeout(LIMIT, self.frames.next_line()).await;
        let line = line.expect("the engine says nothing").unwrap()?;
        Some(serde_json::from_str(&line).unwrap())
    }

    /// Send the command and return its answer.
    async fn ask(&mut self, command: Value) -> Value {
        self.send(&command).await;
        loop {
            let frame = self.frame().await.expect("an answer");
            if !matches!(frame["op"].as_str(), Some("entry" | "observation")) {
                return frame;
            }
            self.told.push_back(frame);
        }
    }

    async fn done(&mut self, command: Value) {
        let answer = self.ask(command).await;
        assert_eq!(answer, json!({"op":"process_result","error":null}));
    }

    async fn publish(&mut self, batch: &[&str]) -> Value {
        self.ask(json!({"op":"publish","batch":batch})).await
    }

    async fn start(&mut self, name: &str, script: &str) {
        self.done(json!({"op":"spawn","peer":name,"command":["/bin/sh","-c",script]}))
            .await;
    }

    /// Wait until the engine knows all that the program did: its name is free
    /// from then on.
    async fn until_done(&mut self, name: &str) {
        let again = json!({"op":"spawn","peer":name,"command":["/no/such/program"]});
        loop {
            let answer = self.ask(again.clone()).await;
            if !answer["error"]["message"].to_string().contains("exists") {
                return;
            }
        }
    }

    async fn write(&mut self, name: &str, line: &str) {
        self.done(json!({"op":"deliver","peer":name,"line":line}))
            .await;
    }

    /// The next row or observation.
    async fn next(&mut self) -> Value {
        match self.told.pop_front() {
            Some(frame) => frame,
            None => self.frame().await.expect("a row or an observation"),
        }
    }

    async fn row(&mut self) -> (u64, String) {
        let frame = self.next().await;
        assert_eq!(frame["op"], "entry", "{frame}");
        let row = frame["row"].as_str().unwrap().to_owned();
        (frame["position"].as_u64().unwrap(), row)
    }

    /// All a program writes until it ends, and its exit code.
    async fn until_exit(&mut self, name: &str) -> (Vec<String>, Vec<String>, i64) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        loop {
            let frame = self.next().await;
            let did = &frame["observation"];
            assert_eq!(did["peer"], name, "{frame}");
            let text = |value: &Value| value.as_str().unwrap().to_owned();
            match did["kind"].as_str().unwrap() {
                "stdout" => out.extend(did["lines"].as_array().unwrap().iter().map(text)),
                "stderr" => err.push(text(&did["line"])),
                "exit" => return (out, err, did["code"].as_i64().unwrap()),
                other => panic!("unknown observation {other}"),
            }
        }
    }

    async fn exit(mut self, code: i32) {
        self.send(&json!({"op":"exit","code":code})).await;
        while let Some(frame) = self.frame().await {
            let op = frame["op"].as_str();
            assert!(
                matches!(op, Some("entry" | "observation")),
                "exit has no answer"
            );
        }
        assert_eq!(self.engine.await.unwrap(), code);
    }
}

#[tokio::test]
async fn the_log_is_read_from_any_position_and_then_as_it_grows() {
    let mut client = Client::new();
    let reading = |end| json!({"op":"reading","through":end});
    let published = |end| json!({"op":"published","through":end});
    let read = |position| json!({"op":"read_from","position":position});

    assert_eq!(client.ask(read(1)).await, reading(0));
    assert_eq!(client.publish(&["not JSON", ""]).await, published(2));
    assert_eq!(client.row().await, (1, "not JSON".into()));
    assert_eq!(client.row().await, (2, String::new()));

    assert_eq!(client.ask(read(2)).await, reading(2));
    assert_eq!(client.row().await, (2, String::new()));
    assert_eq!(client.ask(read(4)).await, reading(2));
    assert_eq!(client.publish(&[]).await, published(2));
    assert_eq!(client.publish(&["c", "d", "e"]).await, published(5));
    assert_eq!(client.row().await, (4, "d".into()));
    assert_eq!(client.row().await, (5, "e".into()));
    client.exit(7).await;
}

#[tokio::test]
async fn an_answer_does_not_wait_for_a_long_log_to_be_read() {
    let mut client = Client::new();
    let row = "x".repeat(1024);
    client.publish(&vec![row.as_str(); 5_000]).await;
    client.ask(json!({"op":"read_from","position":1})).await;
    client.publish(&["last"]).await;
    let before = client.told.len();
    assert!(before < 2_500, "{before} rows came before the answer");
    for position in 1..=5_000 {
        assert_eq!(client.row().await.0, position);
    }
    assert_eq!(client.row().await, (5_001, "last".into()));
}

#[tokio::test]
async fn a_program_gets_its_lines_then_the_end_of_input_and_exits_after_its_last_output() {
    let mut client = Client::reading().await;
    client.start("a b", "cat; printf 'end'; exit 9").await;
    for line in ["a", "", "b\r\r\n", "\0ü"] {
        client.write("a b", line).await;
    }
    client.done(json!({"op":"close_input","peer":"a b"})).await;
    let late = client
        .ask(json!({"op":"deliver","peer":"a b","line":"late"}))
        .await;
    assert_eq!(late["error"], json!({"kind":"unavailable","peer":"a b"}));

    let (out, err, code) = client.until_exit("a b").await;
    assert_eq!(out, ["a", "", "b\r\r", "\0ü", "end"]);
    assert_eq!((err.len(), code), (0, 9));
    client.start("a b", "exit 0").await;
    assert_eq!(
        client.until_exit("a b").await.2,
        0,
        "the name is free again"
    );
    assert_eq!(
        client.publish(&[]).await["through"],
        0,
        "none of it is a row"
    );
    client.exit(0).await;
}

#[tokio::test]
async fn a_line_has_no_size_limit_and_no_newline_inside() {
    let mut client = Client::reading().await;
    client.start("cat", "cat").await;
    let refused = client
        .ask(json!({"op":"deliver","peer":"cat","line":"two\nlines"}))
        .await;
    assert_eq!(refused["error"], json!({"kind":"invalid_framing"}));
    let large = "x".repeat(16 * 1024 * 1024 + 1);
    client.write("cat", &large).await;
    client.write("cat", "next").await;
    client.done(json!({"op":"close_input","peer":"cat"})).await;
    let (out, ..) = client.until_exit("cat").await;
    assert!(out == [large, "next".into()]);
}

#[tokio::test]
async fn a_program_that_does_not_read_holds_up_nobody_and_loses_nothing() {
    let mut client = Client::reading().await;
    // Its wait has an end, or a failed test would leave it behind.
    let slow = "for _ in $(seq 3000); do [ -e \"$0\" ] && break; sleep 0.01; done; cat";
    let folder = tempfile::tempdir().unwrap();
    let go = folder.path().join("go");
    client
        .done(json!({"op":"spawn","peer":"slow","command":["/bin/sh","-c",slow,go]}))
        .await;
    let lines: Vec<_> = (0..200)
        .map(|i| format!("{i} {}", "x".repeat(4096)))
        .collect();
    for line in &lines {
        client.write("slow", line).await;
    }
    client.done(json!({"op":"close_input","peer":"slow"})).await;

    client.start("other", "echo quick").await;
    assert_eq!(client.until_exit("other").await.0, ["quick"]);
    client.publish(&["row"]).await;
    assert_eq!(client.row().await, (1, "row".into()));

    std::fs::write(&go, "").unwrap();
    assert_eq!(client.until_exit("slow").await.0, lines);
}

#[tokio::test]
async fn a_program_that_closed_its_input_can_no_longer_be_written_to() {
    let mut client = Client::reading().await;
    client
        .start("deaf", "exec 0<&-; echo closed; exec sleep 60")
        .await;
    client.next().await;
    client.write("deaf", "breaks the pipe").await;
    let refused = async {
        loop {
            let answer = client
                .ask(json!({"op":"deliver","peer":"deaf","line":"x"}))
                .await;
            if !answer["error"].is_null() {
                return answer;
            }
        }
    };
    let refused = timeout(LIMIT, refused).await.unwrap();
    assert_eq!(refused["error"]["kind"], "unavailable");
    client.done(json!({"op":"kill","peer":"deaf"})).await;
    assert_eq!(client.until_exit("deaf").await.2, 128 + 9);
}

#[tokio::test]
async fn output_that_is_no_text_ends_a_programs_input_but_not_its_stderr() {
    let mut client = Client::reading().await;
    let script =
        r"printf 'good\n\377\nlost\n'; read -r line || printf 'closed\n\nbad \377\ntail' >&2";
    client.start("odd", script).await;
    let (out, err, code) = client.until_exit("odd").await;
    assert_eq!(out, ["good"]);
    assert_eq!(err, ["closed", "", "bad \u{fffd}", "tail"]);
    assert_eq!(code, 0);
}

#[tokio::test]
async fn kill_ends_a_program_and_what_it_started() {
    let mut client = Client::reading().await;
    client.start("parent", "sleep 60 & echo ready; wait").await;
    client.next().await;
    client
        .done(json!({"op":"close_input","peer":"parent"}))
        .await;
    client.done(json!({"op":"kill","peer":"parent"})).await;
    // Its sleep holds the same stdout, so the exit comes only once that is gone.
    assert_eq!(client.until_exit("parent").await.2, 128 + 9);
    let again = client.ask(json!({"op":"kill","peer":"parent"})).await;
    assert_eq!(again["error"]["kind"], "unavailable");
}

#[tokio::test]
async fn a_program_that_ended_takes_no_more_commands_while_its_output_is_open() {
    let mut client = Client::reading().await;
    client
        .start("parent", "sleep 60 <&0 & echo $!; exit 3")
        .await;
    let sleep = client.next().await["observation"]["lines"][0].clone();
    let deliver = json!({"op":"deliver","peer":"parent","line":"x"});
    let ended = async { while client.ask(deliver.clone()).await["error"].is_null() {} };
    timeout(LIMIT, ended).await.unwrap();
    for op in ["kill", "close_input"] {
        let answer = client.ask(json!({"op":op,"peer":"parent"})).await;
        assert_eq!(answer["error"]["kind"], "unavailable");
    }
    let again = json!({"op":"spawn","peer":"parent","command":["cat"]});
    let answer = client.ask(again).await["error"]["message"].to_string();
    assert!(answer.contains("already exists"), "{answer}");

    let kill = json!({"op":"spawn","peer":"kill","command":["/bin/kill",sleep]});
    client.done(kill).await;
    loop {
        let did = client.next().await["observation"].clone();
        if did["peer"] == "parent" {
            assert_eq!(did["code"], 3);
            return;
        }
    }
}

#[tokio::test]
async fn a_program_that_cannot_start_is_an_answer() {
    let mut client = Client::reading().await;
    client.start("cat", "cat").await;
    for (name, command, why) in [
        ("none", json!(["/no/such/program"]), "/no/such/program"),
        ("empty", json!([]), "empty command"),
        ("cat", json!(["cat"]), "already exists"),
    ] {
        let answer = client
            .ask(json!({"op":"spawn","peer":name,"command":command}))
            .await;
        let message = answer["error"]["message"].as_str().unwrap();
        assert!(message.contains(why), "{message}");
    }
    client.write("cat", "still here").await;
    assert_eq!(client.next().await["observation"]["lines"][0], "still here");
}

#[tokio::test]
async fn an_echo_of_a_row_is_told_after_the_row() {
    let mut client = Client::new();
    let mut sent = HashMap::from([("one", VecDeque::new()), ("two", VecDeque::new())]);
    for name in ["one", "two"] {
        client.start(name, "cat").await;
    }
    for row in 1..=50 {
        client.publish(&["row"]).await;
        for (name, every) in [("one", 1), ("two", 5)] {
            if row % every == 0 {
                client.write(name, &row.to_string()).await;
                sent.get_mut(name).unwrap().push_back(row);
            }
        }
        // So that some echoes come between the rows, and not all after them.
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    for name in ["one", "two"] {
        client.done(json!({"op":"close_input","peer":name})).await;
        client.until_done(name).await;
    }

    // Nothing was told so far, so all of it comes now.
    client.ask(json!({"op":"read_from","position":1})).await;
    let mut rows = 0;
    while !sent.is_empty() {
        let frame = client.next().await;
        if frame["op"] == "entry" {
            rows += 1;
            continue;
        }
        assert_eq!(frame["through"], rows, "{frame}");
        let did = &frame["observation"];
        let name = did["peer"].as_str().unwrap();
        match did["lines"].as_array() {
            Some(lines) => {
                for line in lines {
                    let row = sent.get_mut(name).unwrap().pop_front().unwrap();
                    assert_eq!(*line, row.to_string());
                    assert!(row <= rows, "{frame}");
                }
            }
            None => assert!(sent.remove(name).unwrap().is_empty()),
        }
    }
}

#[tokio::test]
async fn a_client_that_ends_is_obeyed_to_its_last_command() {
    let exit = "{\"op\":\"exit\",\"code\":5}";
    let whole = format!("{exit}\n");
    // A message without its newline was cut off.
    for (last, code) in [(whole.as_str(), 5), (exit, 3), ("no command\n", 3)] {
        // The engine hears of the end before it reads the commands.
        let (ended, end) = tokio::sync::oneshot::channel();
        let mut client = Client::that_ends(async { end.await.unwrap() });
        ended.send(3).unwrap();
        tokio::task::yield_now().await;
        client.commands.write_all(last.as_bytes()).await.unwrap();
        client.commands.shutdown().await.unwrap();
        assert_eq!(timeout(LIMIT, client.engine).await.unwrap().unwrap(), code);
    }
}

#[tokio::test]
async fn a_line_that_is_no_command_is_answered_with_an_error() {
    let mut client = Client::reading().await;
    for line in ["", "{\"op\":", "{\"op\":\"dance\"}"] {
        client.commands.write_all(line.as_bytes()).await.unwrap();
        client.commands.write_all(b"\n").await.unwrap();
        let answer = client.frame().await.unwrap();
        let message = answer["error"]["message"].as_str().unwrap();
        assert!(message.starts_with("invalid bus command"), "{message}");
    }
    assert_eq!(client.publish(&["row"]).await["through"], 1);
}
