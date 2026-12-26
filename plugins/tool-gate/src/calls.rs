//! The calls in progress: from the caller's `tool.invoke` to the one
//! `tool.result` it gets back.
//!
//! A source knows a call by an id the gate makes, so that the source's
//! `tool.result`, which everyone on the bus reads, is not taken for the
//! caller's.

use std::collections::{BTreeMap, HashSet};

use serde_json::{json, Value};

use crate::messages::{text, tool_error};
use crate::policy::{verdict, ApprovalPolicy, Assessment, Mode, Verdict};
use crate::registry::Registry;

const DENIED_BY_SETTING: Assessment =
    Assessment::Denied("the gate is configured to deny this tool");

pub(crate) struct Calls {
    /// By the id the source knows the call by.
    open: BTreeMap<String, Call>,
    made: u64,
    /// Tools denied with `--deny`.
    denied: HashSet<String>,
    file_source: Option<String>,
    file_source_lost: bool,
}

struct Call {
    caller_id: String,
    source: String,
    name: String,
    policy: ApprovalPolicy,
    /// MAG starts an approved file call itself, so for these the gate only
    /// decides.
    file_only: bool,
    phase: Phase,
    /// What the source was sent. The approved call is the same message under
    /// another kind.
    request: Value,
}

#[derive(PartialEq)]
enum Phase {
    /// Its source was asked what it means.
    Preparing,
    /// The person was asked.
    Asked,
    /// Its question was replaced by a later one under the same caller's id, so
    /// no answer can approve it any more. Its source can still end it.
    Superseded,
    Running,
}

impl Calls {
    pub(crate) fn new(denied: HashSet<String>, file_source: Option<String>) -> Self {
        Self {
            open: BTreeMap::new(),
            made: 0,
            denied,
            file_source,
            file_source_lost: false,
        }
    }

    pub(crate) fn invoke(
        &mut self,
        caller_id: &str,
        body: &Value,
        registry: &Registry,
        mode: Mode,
    ) -> Vec<Value> {
        match self.prepare(caller_id, body, registry, mode) {
            Ok(request) => vec![request],
            Err(message) => vec![tool_error(caller_id, &message)],
        }
    }

    /// Ask the source what the call means, unless it cannot run whatever the
    /// source says.
    fn prepare(
        &mut self,
        caller_id: &str,
        body: &Value,
        registry: &Registry,
        mode: Mode,
    ) -> Result<Value, String> {
        let name = text(body, "name")
            .ok_or("tool-gate.tool.invoke missing required string field `name`")?;
        let allowlist = tool_names(body, "allowlist")?;
        let source = registry.source_of(name, allowlist.as_deref())?;
        let policy = text(body, "approval_policy").and_then(ApprovalPolicy::parse).ok_or(
            "tool.invoke requires `approval_policy`, the calling agent's policy: `ReadOnly` or `Default`",
        )?;
        if self.denied.contains(name) {
            if let Verdict::Deny(reason) = verdict(policy, mode, DENIED_BY_SETTING) {
                return Err(not_run(name, &reason));
            }
        }
        let file_only =
            body.get("file_approval").is_some() && self.file_source.as_deref() == Some(source);
        if file_only && self.file_source_lost {
            return Err("File service unavailable before approval".into());
        }
        let id = if file_only {
            format!("file-assessment/{caller_id}")
        } else {
            self.made += 1;
            format!("gate-{}", self.made)
        };

        let mut request = json!({
            "kind": format!("{source}.tool.prepare"),
            "id": id,
            "caller_id": caller_id,
        });
        if let Some(from) = text(body, "from") {
            request["from"] = from.into();
        }
        for field in ["invocation", "allowlist", "approval_policy", "name"] {
            if let Some(value) = body.get(field) {
                request[field] = value.clone();
            }
        }
        request["args"] = body.get("args").cloned().unwrap_or_else(|| json!({}));
        if file_only {
            request["file_approval_id"] = caller_id.into();
        }
        let call = Call {
            caller_id: caller_id.to_owned(),
            source: source.to_owned(),
            name: name.to_owned(),
            policy,
            file_only,
            phase: Phase::Preparing,
            request: request.clone(),
        };
        self.open.insert(id, call);
        Ok(request)
    }

    /// The source says what the call means.
    pub(crate) fn prepared(&mut self, id: &str, answer: &Value, mode: Mode) -> Vec<Value> {
        let Some((id, call)) = self.take(id, Phase::Preparing) else {
            return Vec::new();
        };
        let assessment = match Assessment::read(answer) {
            Ok(_) if self.denied.contains(&call.name) => DENIED_BY_SETTING,
            Ok(assessment) => assessment,
            Err(problem) => {
                let message = format!("tool `{}` could not be decided: {problem}", call.name);
                return call.refuse(&id, &message);
            }
        };
        match verdict(call.policy, mode, assessment) {
            Verdict::Run => self.start(id, call),
            Verdict::Ask(reason) => self.ask(id, call, reason),
            Verdict::Deny(reason) => call.refuse(&id, &not_run(&call.name, &reason)),
        }
    }

    /// The person decides. An approval may replace the arguments; a refusal
    /// may say why.
    pub(crate) fn answered(&mut self, caller_id: &str, answer: &Value) -> Vec<Value> {
        let asked = |call: &Call| call.caller_id == caller_id && call.phase == Phase::Asked;
        let id = self.open.iter().find(|(_, call)| asked(call));
        let id = id.map(|(id, _)| id.clone());
        let Some((id, mut call)) = id.and_then(|id| self.take(&id, Phase::Asked)) else {
            return Vec::new();
        };
        if text(answer, "decision") != Some("approve") {
            let reason = text(answer, "reason").filter(|reason| !reason.is_empty());
            let why = reason.map_or(" by user".to_owned(), |reason| format!(": {reason}"));
            return call.refuse(&id, &format!("tool `{}` denied{why}", call.name));
        }
        if let Some(args) = answer.get("args") {
            call.request["args"] = args.clone();
        }
        self.start(id, call)
    }

    /// Out of the open calls until it is decided where the call goes next.
    fn take(&mut self, id: &str, phase: Phase) -> Option<(String, Call)> {
        self.open.get(id).filter(|call| call.phase == phase)?;
        self.open.remove_entry(id)
    }

    fn ask(&mut self, id: String, mut call: Call, reason: &str) -> Vec<Value> {
        // An answer names the caller's id. If the caller used that id twice,
        // the answer belongs to the question shown last.
        for older in self.open.values_mut() {
            if older.caller_id == call.caller_id && older.phase == Phase::Asked {
                older.phase = Phase::Superseded;
            }
        }
        let mut question = json!({
            "kind": "chat.tool.permission_request",
            "id": call.caller_id,
            "tool": call.name,
            "args": call.request["args"],
            "approval_policy": call.request["approval_policy"],
            "reason": reason,
        });
        if let Some(allowlist) = call.request.get("allowlist") {
            question["allowlist"] = allowlist.clone();
        }
        call.phase = Phase::Asked;
        self.open.insert(id, call);
        vec![question]
    }

    /// Run the call the source prepared, under the same id.
    fn start(&mut self, id: String, mut call: Call) -> Vec<Value> {
        let mut request = call.request.take();
        if call.file_only {
            return vec![json!({
                "kind": "tool.file_allowed", "id": call.caller_id, "args": request["args"],
            })];
        }
        request["kind"] = format!("{}.tool.invoke", call.source).into();
        call.phase = Phase::Running;
        self.open.insert(id, call);
        vec![request]
    }

    pub(crate) fn stream(&self, id: &str, body: &Value) -> Vec<Value> {
        let Some(call) = self.open.get(id) else {
            return Vec::new();
        };
        let mut body = body.clone();
        body["id"] = call.caller_id.as_str().into();
        vec![body]
    }

    /// The call is over, also when its source ends it before it was decided.
    pub(crate) fn result(&mut self, id: &str, body: &Value) -> Vec<Value> {
        let Some(call) = self.open.remove(id) else {
            return Vec::new();
        };
        let mut body = body.clone();
        body["id"] = call.caller_id.into();
        body["name"] = call.name.into();
        vec![body]
    }

    /// A call that has already started can still answer with a receipt.
    /// The gate only passes on the request. Its source owns the result.
    pub(crate) fn cancel(&mut self, caller_id: &str, request_receipt: bool) -> Vec<Value> {
        let mut lines = self.end(caller_id, "the turn was cancelled", |call| {
            call.phase != Phase::Running
        });
        if request_receipt {
            for (id, call) in &self.open {
                if call.caller_id == caller_id {
                    lines.push(json!({"kind": format!("{}.tool.receipt_requested", call.source), "id": id}));
                }
            }
        }
        lines
    }

    /// The caller is gone, and what it started with it.
    pub(crate) fn kill(&mut self, caller_id: &str) -> Vec<Value> {
        self.end(caller_id, "its caller was stopped", |_| true)
    }

    /// The caller gets its result now, and whatever the source or the person
    /// still says about the call finds nothing.
    fn end(&mut self, caller_id: &str, reason: &str, ends: fn(&Call) -> bool) -> Vec<Value> {
        let mut lines = Vec::new();
        let ended = self
            .open
            .extract_if(.., |_, call| call.caller_id == caller_id && ends(call));
        for (id, call) in ended {
            lines.extend(call.drop_at_source(&id));
            if call.phase == Phase::Asked {
                lines.push(question_closed(caller_id));
            }
            lines.push(tool_error(caller_id, &call.stopped(reason)));
        }
        lines
    }

    /// The process behind the file source stopped. MAG answers the callers;
    /// the gate only takes back what the person was asked.
    pub(crate) fn source_lost(&mut self, body: &Value) -> Vec<Value> {
        if self.file_source.is_none() || text(body, "dependency") != self.file_source.as_deref() {
            return Vec::new();
        }
        self.file_source_lost = true;
        self.open
            .extract_if(.., |_, call| call.file_only)
            .filter(|(_, call)| call.phase == Phase::Asked)
            .map(|(_, call)| question_closed(&call.caller_id))
            .collect()
    }

    /// The gate stops: what the sources still run for it has no reader left.
    pub(crate) fn abandon(&self) -> Vec<Value> {
        self.open
            .iter()
            .filter_map(|(id, call)| call.drop_at_source(id))
            .collect()
    }
}

impl Call {
    /// Tell the caller why its tool did not run, and the source to drop what
    /// it prepared.
    fn refuse(&self, id: &str, message: &str) -> Vec<Value> {
        let mut lines = vec![tool_error(&self.caller_id, message)];
        lines.extend(self.drop_at_source(id));
        lines
    }

    fn stopped(&self, reason: &str) -> String {
        if self.phase == Phase::Running {
            format!("tool `{}` was stopped: {reason}", self.name)
        } else {
            not_run(&self.name, reason)
        }
    }

    fn drop_at_source(&self, id: &str) -> Option<Value> {
        (!self.file_only)
            .then(|| json!({ "kind": format!("{}.tool.cancel", self.source), "id": id }))
    }
}

fn not_run(name: &str, reason: &str) -> String {
    format!("tool `{name}` was not run: {reason}")
}

fn question_closed(caller_id: &str) -> Value {
    json!({ "kind": "chat.tool.permission_closed", "id": caller_id })
}

fn tool_names<'a>(body: &'a Value, field: &str) -> Result<Option<Vec<&'a str>>, String> {
    let Some(names) = body.get(field) else {
        return Ok(None);
    };
    let names = names
        .as_array()
        .and_then(|names| names.iter().map(Value::as_str).collect());
    names.map(Some).ok_or_else(|| {
        format!("tool.invoke field `{field}` must be an array containing only tool-name strings")
    })
}
