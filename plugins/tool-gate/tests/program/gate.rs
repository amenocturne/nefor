//! Starts the gate and speaks to it as its actor does.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

pub(crate) struct Gate {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Gate {
    /// It knows no tools yet.
    pub(crate) fn new(arguments: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tool-gate"))
            .args(arguments)
            .env("RUST_LOG", "off")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut gate = Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        assert_eq!(gate.next_line(), json!({"ready": true}));
        assert_eq!(gate.next_line(), mode_changed("safe"));
        gate
    }

    /// It knows a tool of every kind.
    pub(crate) fn with_tools(arguments: &[&str]) -> Self {
        let mut gate = Self::new(arguments);
        let step = with(tool("run_step"), "workflow_only", json!(true));
        let search = with(tool("web_search"), "execution", native("chatgpt"));
        for (source, tools) in [
            ("files", json!([tool("write_file"), tool("read_file")])),
            ("lead-workflow", json!([tool("mag-apply")])),
            ("steps", json!([step])),
            ("chatgpt", json!([search])),
        ] {
            assert_eq!(gate.advertise(source, tools)["kind"], "tool.register");
        }
        gate
    }

    pub(crate) fn in_mode(mode: &str) -> Self {
        let mut gate = Self::with_tools(&[]);
        gate.set_mode(mode);
        gate
    }

    fn next_line(&mut self) -> Value {
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("a line of JSON")
    }

    pub(crate) fn write(&mut self, line: &str) {
        writeln!(self.input.as_ref().unwrap(), "{line}").unwrap();
    }

    /// All that one message makes the gate say.
    pub(crate) fn tell(&mut self, from: &str, body: &Value) -> Vec<Value> {
        self.write(&json!({"from": from, "body": body}).to_string());
        // It answers in order, and refuses this call at once.
        let last = json!({"kind": "tool-gate.tool.invoke", "id": "the last"});
        self.write(&json!({"from": "nobody", "body": last}).to_string());
        let mut said = Vec::new();
        loop {
            let line = self.next_line();
            if line["id"] == "the last" {
                return said;
            }
            said.push(line);
        }
    }

    pub(crate) fn tell_one(&mut self, from: &str, body: &Value) -> Value {
        let mut said = self.tell(from, body);
        assert_eq!(said.len(), 1, "{said:?}");
        said.remove(0)
    }

    /// What `mag` passes on from a caller.
    pub(crate) fn call(&mut self, body: &Value) -> Value {
        self.tell_one("mag", body)
    }

    pub(crate) fn advertise(&mut self, source: &str, tools: Value) -> Value {
        let body = json!({"kind": "tool-gate.tools.advertise", "source": source, "tools": tools});
        self.tell_one(source, &body)
    }

    pub(crate) fn set_mode(&mut self, mode: &str) -> Vec<Value> {
        let body = json!({"kind": "tool-gate.set_mode", "mode": mode});
        self.tell("nefor-tui", &body)
    }

    pub(crate) fn cancel(&mut self, id: &str) -> Vec<Value> {
        let body = json!({"kind": "tool-gate.tool.cancel", "id": id});
        self.tell("mag", &body)
    }

    /// A `write_file` call of a Default caller, brought up to `phase`. Gives the id its source
    /// knows it by.
    pub(crate) fn call_at(&mut self, id: &str, phase: &str) -> Value {
        let inner = self.call(&invoke(id, "write_file", "Default"))["id"].clone();
        if phase != "preparing" {
            let question = self.tell_one("files", &unsure(&inner));
            assert_eq!(question["kind"], "chat.tool.permission_request");
        }
        if phase == "running" {
            let started = self.tell_one("nefor-tui", &answer(id, "approve"));
            assert_eq!(started["kind"], "files.tool.invoke");
        }
        inner
    }

    /// Closes its input, as its owner does at the end. Gives what it still says.
    pub(crate) fn finish(mut self) -> Vec<Value> {
        self.input = None;
        let lines = self.output.by_ref().lines();
        let lines = lines.map(|line| serde_json::from_str(&line.unwrap()).unwrap());
        let said = lines.collect();
        assert!(self.child.wait().unwrap().success());
        said
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn mode_changed(mode: &str) -> Value {
    json!({"kind": "tool-gate.mode_changed", "mode": mode})
}

pub(crate) fn tool(name: &str) -> Value {
    json!({"name": name, "description": "", "parameters": {}, "display": {"compact": {}}})
}

/// The `execution` of a tool that a provider runs itself.
pub(crate) fn native(provider: &str) -> Value {
    json!({"kind": "provider_native", "provider": provider})
}

pub(crate) fn with(mut body: Value, field: &str, value: Value) -> Value {
    body[field] = value;
    body
}

pub(crate) fn invoke(id: &str, name: &str, policy: &str) -> Value {
    json!({"kind": "tool-gate.tool.invoke", "id": id, "from": "worker", "name": name,
        "args": {"path": "x"}, "approval_policy": policy})
}

/// The source's answer to its prepare request with this id.
pub(crate) fn prepared(id: &Value, decision: &str) -> Value {
    json!({"kind": "tool.prepared", "id": id, "decision": decision, "reason": "it writes"})
}

pub(crate) fn unsure(id: &Value) -> Value {
    prepared(id, "unsure")
}

/// The person's answer.
pub(crate) fn answer(id: &str, decision: &str) -> Value {
    json!({"kind": "tool.permission_response", "id": id, "decision": decision})
}

pub(crate) fn error(id: &str, message: &str) -> Value {
    json!({"kind": "tool.result", "id": id, "error": message})
}

pub(crate) fn kinds(lines: &[Value]) -> Vec<&str> {
    let kinds = lines.iter().map(|line| line["kind"].as_str().unwrap());
    kinds.collect()
}
