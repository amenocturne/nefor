//! The mag program with the example config's nodes and provider.
//! The test plays the model, the tools, the commands and the person.

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{json, Value};

use crate::example_nodes::ExampleNodes;
use crate::program::{answer, answer_to, example_nodes, Event, Mag};

pub(crate) const SHELL: &str = "graph.node.shell_script";
pub(crate) const EXEC: &str = "graph.node.process_exec";
/// A node asks a provider. `messages` are only what is new, and the stage adds the whole
/// `conversation`, as the provider sends it to its model.
pub(crate) const ASKED: &str = "conversation.provider.invoke";

pub(crate) struct Stage {
    mag: Mag,
    pub(crate) nodes: ExampleNodes,
    events: RefCell<Vec<Event>>,
    /// Requests to the provider and calls of tools that wait for an answer.
    pending: RefCell<HashMap<String, Event>>,
    pub(crate) data: tempfile::TempDir,
}

/// The program with the node types of the example, and one that only tests use.
pub(crate) fn mag() -> Mag {
    let tests: Vec<Value> =
        serde_json::from_str(include_str!("../fixtures/test-nodes.json")).unwrap();
    Mag::with(&[example_nodes(), tests].concat(), &[])
}

impl std::ops::Deref for Stage {
    type Target = Mag;
    fn deref(&self) -> &Mag {
        &self.mag
    }
}

impl Stage {
    pub(crate) fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let tools = [
            "mag-apply",
            "echo",
            "write_file",
            "read_file",
            "read_image",
            "start-child",
            "lookup",
            "read",
        ];
        let spec = |name| {
            json!({"name": name, "owner": "mock-tools", "description": name,
                "parameters": {"type": "object", "properties": {}}})
        };
        Self {
            mag: mag(),
            nodes: ExampleNodes::new("table", data.path(), &tools.map(spec)),
            events: RefCell::default(),
            pending: RefCell::default(),
            data,
        }
    }

    /// Hands a message to the config's actors, and their answers to the program.
    /// Returns the answers of nodes among them.
    pub(crate) fn act(&self, source: &str, body: &Value) -> Vec<Event> {
        let body = body.as_object().unwrap();
        let mut answers = Vec::new();
        for (i, row) in self.nodes.step(source, body).into_iter().enumerate() {
            let event = row["event"]["body"].as_object().unwrap();
            // The bus has only the receipt of what a node of an agent is given.
            let is_receipt = i == 0 && event["kind"] == "graph.node.pending";
            let said = if is_receipt { body } else { event };
            self.events.borrow_mut().push(said.clone());
            if event["kind"] == ASKED {
                let delivered = row["delivered"].as_array().unwrap();
                assert_eq!(delivered.len(), 1, "{row}");
                assert_eq!(delivered[0]["request_id"], event["request_id"]);
                let mut events = self.events.borrow_mut();
                let asked = events.last_mut().unwrap();
                asked.insert("conversation".into(), delivered[0]["messages"].clone());
                self.wait_for(&event["request_id"], asked);
            }
            for line in row["to_mag"].as_array().into_iter().flatten() {
                answers.extend(self.to_mag(&line["body"]));
            }
        }
        answers
    }

    fn to_mag(&self, line: &Value) -> Vec<Event> {
        let message = line.as_object().unwrap();
        match line["kind"].as_str().unwrap() {
            "mag.schema" => {
                let answers = self.mag.tell("test", line);
                answers
                    .iter()
                    .flat_map(|answer| self.act("mag", &json!(answer)))
                    .collect()
            }
            "tool.invoke" => {
                self.wait_for(&line["id"], message);
                self.act("mag", line)
            }
            kind @ ("tool.cancel" | "tool.kill") => {
                // A cancelled call runs here already, so it still has a result.
                if kind == "tool.kill" {
                    let id = line["id"].as_str().unwrap();
                    self.pending.borrow_mut().remove(id);
                }
                self.events.borrow_mut().push(message.clone());
                Vec::new()
            }
            "graph.node.done" => {
                self.mag.done(message);
                vec![message.clone()]
            }
            // The program gets only the result of a tool that a node waits for.
            kind => {
                assert_eq!(kind, "tool.result");
                Vec::new()
            }
        }
    }

    fn wait_for(&self, id: &Value, request: &Event) {
        let id = id.as_str().unwrap().to_owned();
        self.pending.borrow_mut().insert(id, request.clone());
    }

    /// Plays on until the program has nothing more to say, and gives what happened.
    pub(crate) fn drain(&self) -> Vec<Event> {
        self.drain_with(stub_answer)
    }

    pub(crate) fn drain_with(&self, stub: impl Fn(&Event) -> Event) -> Vec<Event> {
        let mut events = Vec::new();
        loop {
            events.append(&mut self.events.borrow_mut());
            let said = self.mag.take_events();
            if said.is_empty() {
                return events;
            }
            for body in said {
                if body["kind"] == "test.stub" {
                    self.mag.done(&stub(&body));
                }
                if body["kind"] == SHELL || body["kind"] == EXEC {
                    self.events.borrow_mut().push(body);
                } else {
                    self.act("mag", &json!(body));
                }
            }
        }
    }

    /// The answer of the model: a text, or calls of tools `{id, name, arguments}`.
    pub(crate) fn say(&self, request: &Event, text: &str) {
        self.model_answers(
            request,
            json!({"role": "assistant", "content": text, "tool_calls": []}),
        );
    }

    pub(crate) fn call(&self, request: &Event, calls: Value) {
        self.model_answers(
            request,
            json!({"role": "assistant", "content": "", "tool_calls": calls}),
        );
    }

    fn model_answers(&self, request: &Event, message: Value) {
        let heard = self.provider_says(request, "completed", message);
        assert!(heard, "nobody waits for {request:?}");
    }

    /// How a request ended. Whether a node still waited for it.
    pub(crate) fn provider_says(&self, request: &Event, event: &str, message: Value) -> bool {
        self.pending
            .borrow_mut()
            .remove(request["request_id"].as_str().unwrap());
        let event = json!({"kind": "conversation.provider.event", "event": event,
            "provider": request["provider"], "conversation_id": request["conversation_id"],
            "request_id": request["request_id"], "message": message});
        !self.act("provider", &event).is_empty()
    }

    /// The result of a tool call. Whether a node still waited for it.
    pub(crate) fn tool_result(&self, id: &str, result: &Value, delivery: Option<&str>) -> bool {
        if self.pending.borrow_mut().remove(id).is_none() {
            return false;
        }
        let mut body = json!({"kind": "tool.result", "id": id, "output": result});
        if let Some(delivery) = delivery {
            body["completion_delivery"] = json!(delivery);
        }
        self.act("tool-gate", &body);
        true
    }

    /// The end of a command `{stdout, stderr, termination: {kind, code|signal|milliseconds}}`.
    /// Whether the run still waited for it.
    pub(crate) fn finish_shell(&self, step: &Event, result: &Value) -> bool {
        let termination = &result["termination"];
        let (constructor, key) = match termination["kind"].as_str() {
            Some("code") => ("ProcessExited", "code"),
            Some("signal") => ("ProcessSignaled", "signal"),
            Some("timeout") => ("ProcessTimedOut", "milliseconds"),
            _ => panic!("unknown process termination: {termination}"),
        };
        let value = json!({
            "stdout": result["stdout"], "stderr": result["stderr"],
            "termination": {"constructor": constructor, "value": {key: termination[key]}},
        });
        self.mag.done(&answer(step, "nefor.process.Result", value))
    }
}

/// A stub says its param `value`, or else what it got. With the param `only` it says what
/// that constructor holds, and nothing of the others.
fn stub_answer(firing: &Event) -> Event {
    let (params, input) = (&firing["params"], &firing["input"]);
    let Some(only) = params.get("only") else {
        let value = params.get("value").unwrap_or(input);
        return answer(firing, "stub.Out", value.clone());
    };
    if input["constructor"] == *only {
        return answer(firing, "stub.Out", input["value"].clone());
    }
    let mut nothing = answer_to(firing);
    nothing.insert("outputs".into(), json!([]));
    nothing
}

pub(crate) fn provider_request(events: &[Event]) -> &Event {
    request_to(events, "mock-provider")
}

/// The only request to a provider among `events`.
pub(crate) fn request_to<'a>(events: &'a [Event], provider: &str) -> &'a Event {
    let mut requests = events.iter().filter(|e| e["kind"] == ASKED);
    let request = requests
        .next()
        .unwrap_or_else(|| panic!("missing request: {events:?}"));
    assert_eq!(request["provider"], provider);
    assert!(requests.next().is_none());
    request
}

/// The first shell step sent to the config, or the one for `node`.
pub(crate) fn shell_step<'a>(events: &'a [Event], node: Option<&str>) -> &'a Event {
    events
        .iter()
        .find(|e| e["kind"] == SHELL && node.is_none_or(|node| e["node_id"] == node))
        .unwrap_or_else(|| panic!("missing shell step {node:?}: {events:#?}"))
}

pub(crate) fn tool_invoke<'a>(events: &'a [Event], name: &str) -> &'a Event {
    events
        .iter()
        .find(|e| e["kind"] == "tool.invoke" && e["name"] == name)
        .unwrap_or_else(|| panic!("missing tool.invoke for {name}: {events:#?}"))
}

/// Whether a node asks for something that the test has to answer.
pub(crate) fn dispatched(e: &Event) -> bool {
    e["kind"] == "tool.invoke" || e["kind"] == ASKED
}
