//! Tool calls on their way out. A node says `tool.invoke`, `tool.cancel` and
//! `tool.kill`, and they go to the tool gate, which decides whether a call may run.
//!
//! A call to read or write a file goes on from here once the gate allows it,
//! straight to the actor that has the files. So for those this remembers who asked,
//! and counts the result only from there.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

use crate::lines::Lines;

const FILE_TOOLS: [&str; 3] = ["read_file", "read_image", "write_file"];

/// The call of a workflow action has its own endpoint, which checks more than the gate does.
const RETIRED_MARKER: &str = "workflow_node";
const RETIRED: &str =
    "tool.invoke no longer accepts `workflow_node`; use the workflow action endpoint";

pub(crate) type Body = Map<String, Value>;

#[derive(Debug)]
pub(crate) struct ToolCalls {
    gate: String,
    gate_lost: bool,
    files: Option<Files>,
}

/// The actor that has the files, and the calls that concern it.
#[derive(Debug)]
struct Files {
    actor: String,
    lost: bool,
    /// Calls the gate has, other than for files.
    gated: BTreeSet<String>,
    calls: BTreeMap<String, FileCall>,
    asked: u64,
    dispatched: u64,
}

#[derive(Debug)]
struct FileCall {
    name: String,
    from: Value,
    invocation: Value,
    phase: Phase,
}

#[derive(Debug)]
enum Phase {
    /// The gate is deciding. A killed call is still decided, for the gate to close it.
    Deciding {
        killed: bool,
        /// The gate's name for the preparation of the files, once it has asked for that.
        preparation: Option<String>,
    },
    Dispatched,
}

impl ToolCalls {
    pub(crate) fn new(gate: String, file_actor: Option<String>) -> Self {
        Self {
            gate,
            gate_lost: false,
            files: file_actor.map(|actor| Files {
                actor,
                lost: false,
                gated: BTreeSet::new(),
                calls: BTreeMap::new(),
                asked: 0,
                dispatched: 0,
            }),
        }
    }

    pub(crate) fn invoke(&mut self, body: &Body, lines: &mut Lines) {
        match self.gate_request(body) {
            Ok(request) => lines.say(&request),
            Err(reason) => {
                if let Some(id) = text(body, "id") {
                    say_unanswered(id, reason, lines);
                }
            }
        }
    }

    /// The call as the gate takes it: the arguments beside what the node allows itself.
    fn gate_request(&mut self, body: &Body) -> Result<Body, &'static str> {
        let nothing = Body::new();
        let request = body.get("args").and_then(Value::as_object);
        let request = request.unwrap_or(&nothing);
        if body.contains_key(RETIRED_MARKER) || request.contains_key(RETIRED_MARKER) {
            return Err(RETIRED);
        }
        if self.gate_lost {
            return Err("Tool gate unavailable");
        }
        let id = text(body, "id");
        let name = body.get("name").or_else(|| request.get("name"));
        let args = match request.get("args") {
            Some(args @ Value::Object(_)) => args.clone(),
            _ => Value::Object(request.clone()),
        };
        let mut call = Body::new();
        call.insert("kind".into(), json!(format!("{}.tool.invoke", self.gate)));
        call.insert("args".into(), args);
        let fields = [
            ("id", body.get("id").filter(|id| id.is_string())),
            ("from", body.get("from").filter(|from| from.is_string())),
            (
                "invocation",
                body.get("invocation").filter(|call| call.is_object()),
            ),
            ("name", name.filter(|name| name.is_string())),
            ("allowlist", request.get("allowlist")),
            ("request_local_tools", request.get("request_local_tools")),
            ("approval_policy", request.get("approval_policy")),
        ];
        for (field, value) in fields {
            if let Some(value) = value.filter(|value| !value.is_null()) {
                call.insert(field.into(), value.clone());
            }
        }
        if let Some(files) = &mut self.files {
            if request.get("file_continuation") == Some(&Value::Bool(true)) {
                files.ask(&mut call)?;
            } else if let Some(id) = id {
                files.gated.insert(id.to_owned());
            }
        }
        Ok(call)
    }

    /// The node's turn is over. The gate refuses the call if it hasn't allowed it yet.
    /// Otherwise it goes on to its end.
    pub(crate) fn cancel(&mut self, body: &Body, lines: &mut Lines) {
        if let Some(id) = text(body, "id") {
            lines.say(&json!({"kind": format!("{}.tool.cancel", self.gate), "id": id}));
        }
    }

    /// The node is gone, so nobody waits for the call.
    pub(crate) fn kill(&mut self, body: &Body, lines: &mut Lines) {
        let Some(id) = text(body, "id") else { return };
        if let Some(files) = &mut self.files {
            match files.calls.get_mut(id).map(|call| &mut call.phase) {
                Some(Phase::Deciding { killed, .. }) => *killed = true,
                Some(Phase::Dispatched) => {
                    files.calls.remove(id);
                    let kind = format!("{}.file.detach", files.actor);
                    return lines.say(&json!({"kind": kind, "id": id}));
                }
                None => {
                    files.gated.remove(id);
                }
            }
        }
        lines.say(&json!({"kind": format!("{}.tool.kill", self.gate), "id": id}));
    }

    /// The gate has asked the files' actor to prepare a call that waits for a decision.
    pub(crate) fn preparing(&mut self, source: &str, kind: &str, body: &Body, lines: &mut Lines) {
        let Some(files) = &mut self.files else { return };
        if source != self.gate || kind != format!("{}.tool.prepare", files.actor) {
            return;
        }
        let (Some(id), Some(asked_for)) = (text(body, "file_approval_id"), text(body, "id")) else {
            return;
        };
        if asked_for.is_empty() || asked_for == id {
            return;
        }
        let Some(Phase::Deciding {
            killed,
            preparation: preparation @ None,
        }) = files.calls.get_mut(id).map(|call| &mut call.phase)
        else {
            return;
        };
        *preparation = Some(asked_for.to_owned());
        if files.lost {
            if !*killed {
                say_unanswered(id, "File service unavailable before approval", lines);
            }
            files.calls.remove(id);
        }
    }

    /// The gate allows a call for files, with the arguments it has decided on.
    pub(crate) fn allowed(&mut self, source: &str, body: &Body, lines: &mut Lines) {
        let Some(files) = &mut self.files else { return };
        let (Some(id), Some(args)) = (text(body, "id"), body.get("args")) else {
            return;
        };
        let Some(call) = files.calls.get_mut(id).filter(|_| source == self.gate) else {
            return;
        };
        let Phase::Deciding {
            killed,
            preparation: Some(preparation),
        } = &call.phase
        else {
            return;
        };
        files.dispatched += 1;
        let mut execute = json!({
            "kind": format!("{}.file.execute", files.actor),
            "id": id,
            "name": call.name,
            "from": call.from,
            "invocation": call.invocation,
            "args": args,
            "sequence": files.dispatched,
            "subscribed": !killed,
        });
        if call.name == "write_file" {
            execute["preparation_id"] = json!(preparation);
        }
        lines.say(&execute);
        if *killed {
            files.calls.remove(id);
        } else {
            call.phase = Phase::Dispatched;
        }
    }

    /// A call is over once whoever has it says its result.
    pub(crate) fn result(&mut self, source: &str, body: &Body) {
        let (Some(files), Some(id)) = (&mut self.files, text(body, "id")) else {
            return;
        };
        let from = match files.calls.get(id).map(|call| &call.phase) {
            Some(Phase::Dispatched) => &files.actor,
            Some(Phase::Deciding { .. }) | None => &self.gate,
        };
        if source == from && files.calls.remove(id).is_none() {
            files.gated.remove(id);
        }
    }

    /// An actor these calls depend on has ended. What it had is over without a result.
    pub(crate) fn lost(&mut self, actor: &str, lines: &mut Lines) {
        const LOST: &str = "Tool service unavailable; outcome may be unknown";
        let gate_lost = actor == self.gate;
        self.gate_lost |= gate_lost;
        let Some(files) = &mut self.files else { return };
        let files_lost = actor == files.actor;
        files.lost |= files_lost;
        let mut over = Vec::new();
        if gate_lost {
            let gated = std::mem::take(&mut files.gated);
            over.extend(gated.into_iter().map(|id| (id, true)));
        }
        // A dispatched call is settled by the actor that took it, which outlives its service.
        files.calls.retain(|id, call| {
            let Phase::Deciding {
                killed,
                preparation,
            } = &call.phase
            else {
                return true;
            };
            let is_over = gate_lost || files_lost && preparation.is_some();
            if is_over {
                over.push((id.clone(), !*killed));
            }
            !is_over
        });
        over.sort_unstable();
        for (id, answer) in over {
            if gate_lost {
                lines.say(&json!({"kind": "chat.tool.permission_closed", "id": id}));
            }
            if answer {
                say_unanswered(&id, LOST, lines);
            }
        }
    }
}

impl Files {
    /// Marks the request as one for files, and remembers who asked.
    fn ask(&mut self, request: &mut Body) -> Result<(), &'static str> {
        const INVALID: &str = "invalid file continuation provenance";
        let id = text(request, "id").ok_or(INVALID)?;
        let name = text(request, "name").ok_or(INVALID)?;
        let from = request.get("from").ok_or(INVALID)?;
        let invocation = request.get("invocation").ok_or(INVALID)?;
        if !FILE_TOOLS.contains(&name)
            || invocation["actor_id"] != *from
            || invocation["capability_id"] != id
            || self.calls.contains_key(id)
        {
            return Err(INVALID);
        }
        let call = FileCall {
            name: name.to_owned(),
            from: from.clone(),
            invocation: invocation.clone(),
            phase: Phase::Deciding {
                killed: false,
                preparation: None,
            },
        };
        self.calls.insert(id.to_owned(), call);
        self.asked += 1;
        request.insert("file_approval".into(), json!(self.asked));
        Ok(())
    }
}

/// Tells the node that made a call that no result will come.
fn say_unanswered(id: &str, error: &str, lines: &mut Lines) {
    lines.say(&json!({"kind": "tool.result", "id": id, "unanswered": true, "error": error}));
}

pub(crate) fn text<'a>(body: &'a Body, field: &str) -> Option<&'a str> {
    body.get(field).and_then(Value::as_str)
}
