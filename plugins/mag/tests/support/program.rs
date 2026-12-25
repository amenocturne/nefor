//! The mag program as its owner sees it: lines in and lines out.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Map, Value};

pub(crate) const PROGRAM: &str = env!("CARGO_BIN_EXE_mag-plugin");

pub(crate) type Event = Map<String, Value>;

pub(crate) struct Mag {
    pub(crate) process: Child,
    pub(crate) input: RefCell<Option<ChildStdin>>,
    lines: Receiver<Event>,
    pub(crate) hello: Event,
    /// What it has said that no test has taken yet.
    pub(crate) said: RefCell<Vec<Event>>,
    /// What has become of the runs that have ended.
    pub(crate) results: RefCell<HashMap<String, Event>>,
    asked: Cell<u64>,
}

/// The node types of the example config.
pub(crate) fn example_nodes() -> Vec<Value> {
    serde_json::from_str(include_str!(
        "../../../../examples/nefor-agent/nodes/declarations.json"
    ))
    .unwrap()
}

impl Mag {
    pub(crate) fn with(nodes: &[Value], args: &[&str]) -> Self {
        let mut mag = Self::spawn(nodes, args);
        mag.hello = mag.next();
        assert_eq!(mag.hello["kind"], "mag.hello");
        mag
    }

    /// The program once it is ready, and before it has said more.
    pub(crate) fn spawn(nodes: &[Value], args: &[&str]) -> Self {
        let file = tempfile::NamedTempFile::new().unwrap();
        serde_json::to_writer(&file, nodes).unwrap();
        let mut process = Command::new(PROGRAM)
            .arg("--nodes")
            .arg(file.path())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(process.stdout.take().unwrap());
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            // The nodes are read by the time it has anything else to say, or has ended.
            let _file = file;
            for line in output.lines() {
                if sender.send(read_line(&line.unwrap())).is_err() {
                    return;
                }
            }
        });
        let mag = Self {
            input: RefCell::new(process.stdin.take()),
            process,
            lines,
            hello: Event::new(),
            said: RefCell::default(),
            results: RefCell::default(),
            asked: Cell::new(0),
        };
        assert_eq!(mag.next(), *json!({"ready": true}).as_object().unwrap());
        mag
    }

    /// The next line, or nothing once the program has closed its output.
    pub(crate) fn try_next(&self) -> Option<Event> {
        match self.lines.recv_timeout(Duration::from_secs(120)) {
            Ok(line) => Some(line),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
            Err(error) => panic!("the program says nothing: {error}"),
        }
    }

    pub(crate) fn next(&self) -> Event {
        self.try_next().expect("the program has ended")
    }

    pub(crate) fn write(&self, line: &str) {
        self.write_bytes(line.as_bytes());
        self.write_bytes(b"\n");
    }

    pub(crate) fn write_bytes(&self, bytes: &[u8]) {
        let mut input = self.input.borrow_mut();
        input.as_mut().unwrap().write_all(bytes).unwrap();
    }

    pub(crate) fn send(&self, from: &str, body: &Value) {
        self.write(&json!({"from": from, "body": body}).to_string());
    }

    /// Sends a message, and gives everything it leads to.
    pub(crate) fn tell(&self, from: &str, body: &Value) -> Vec<Event> {
        self.send(from, body);
        self.heard()
    }

    /// Everything the program says about what it has been sent.
    pub(crate) fn heard(&self) -> Vec<Event> {
        self.asked.set(self.asked.get() + 1);
        let id = format!("heard:{}", self.asked.get());
        self.send("test", &json!({"kind": "mag.ping", "id": id}));
        let is_pong = |event: &Event| event.get("in_reply_to") == Some(&json!(id));
        let events: Vec<Event> =
            std::iter::from_fn(|| Some(self.next()).filter(|event| !is_pong(event))).collect();
        for event in events.iter().filter(|e| e["kind"] == "mag.run_result") {
            let run = event["run_id"].as_str().unwrap();
            let before = (self.results.borrow_mut()).insert(run.to_owned(), event.clone());
            assert!(before.is_none(), "{run} ended twice");
        }
        events
    }

    /// Like `tell`, and keeps what is said for `take_events`. Whether anything was.
    pub(crate) fn step(&self, from: &str, body: &Value) -> bool {
        let heard = self.tell(from, body);
        let something = !heard.is_empty();
        self.said.borrow_mut().extend(heard);
        something
    }

    pub(crate) fn take_events(&self) -> Vec<Event> {
        self.said.take()
    }

    /// Asks for a run of `program` with more fields in the request. The answer comes
    /// at once when it cannot start.
    pub(crate) fn execute(
        &self,
        from: &str,
        run: &str,
        program: &Value,
        fields: Value,
    ) -> Result<(), String> {
        let mut request = json!({"kind": "mag.execute", "id": run, "run_id": run,
            "session_id": "mock-session", "artifact": program});
        for (name, value) in fields.as_object().unwrap() {
            request[name] = value.clone();
        }
        self.accepted(from, &request)
    }

    pub(crate) fn accepted(&self, from: &str, request: &Value) -> Result<(), String> {
        let heard = self.tell(from, request);
        let refusal = heard
            .iter()
            .find_map(|event| match event["kind"].as_str()? {
                "mag.error" => event["message"].as_str(),
                "mag.applied" => event.get("error")?.as_str(),
                _ => None,
            });
        let refusal = refusal.map(str::to_owned);
        self.said.borrow_mut().extend(heard);
        refusal.map_or(Ok(()), Err)
    }

    /// Answers a firing. Whether the run still waited for that.
    pub(crate) fn done(&self, done: &Event) -> bool {
        self.step("nodes", &json!(done))
    }

    pub(crate) fn kill(&self, run: &str) {
        self.step("test", &json!({"kind": "mag.kill_run", "run_id": run}));
    }
}

impl Drop for Mag {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// The JSON of a type can be deeper than `serde_json` goes by itself.
fn read_line(line: &str) -> Event {
    let mut input = serde_json::Deserializer::from_str(line);
    input.disable_recursion_limit();
    Event::deserialize(&mut input).unwrap()
}

/// An answer to the firing `fired`, with the value `value` on `wire`.
pub(crate) fn answer(fired: &Event, wire: &str, value: Value) -> Event {
    let mut done = answer_to(fired);
    done.insert("output".into(), json!({"wire": wire, "value": value}));
    done
}

/// An answer to the firing `fired` that has neither a value nor an error yet.
pub(crate) fn answer_to(fired: &Event) -> Event {
    let mut done = Event::new();
    done.insert("kind".into(), json!("graph.node.done"));
    for field in ["run_id", "node_id", "firing_id"] {
        done.insert(field.into(), fired[field].clone());
    }
    done
}

pub(crate) fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Where the programs of tests find MAG's library, nefor's and the example's.
pub(crate) fn module_roots() -> [PathBuf; 3] {
    [
        crate::mag_checkout::root().join("lib"),
        repository().join("mag/lib"),
        repository().join("examples/nefor-agent/mag/lib"),
    ]
}

/// Compiles a program for the node types of `mag`.
pub(crate) fn compile(mag: &Mag, source: &str) -> Result<Value, String> {
    let request = mag::CompileRequest {
        source,
        source_dir: &repository().join("plugins/mag/tests/fixtures/sources"),
        inputs: json!({"factory_contracts": mag.hello["factory_contracts"]}),
        module_roots: &module_roots(),
        options: mag::CompilerOptions::default(),
    };
    mag::compile(request, None).map_err(|error| error.to_string())
}
