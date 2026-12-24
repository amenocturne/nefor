// What becomes of a tool call on its way out. A node sends `tool.invoke` and
// `tool.cancel`; MAG rewrites them for the tool gate. A call to read or write a
// file goes on from here once the gate allows it, straight to the actor that has
// the files, so MAG remembers who asked and accepts a result only from there.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

const TOOL_INVOKE: &str = "tool.invoke";
const TOOL_CANCEL: &str = "tool.cancel";

pub(crate) const FILE_ALLOWED: &str = "tool.file_allowed";

// A node's right to dispatch once outlives its subscription. No Lua actor,
// run context, or original argument payload is retained here.
struct FileContinuation {
    name: String,
    from: Value,
    invocation: Value,
    phase: FilePhase,
}

enum FilePhase {
    Deciding {
        subscribed: bool,
        selection: Option<FileAssessmentId>,
    },
    Dispatched,
}

struct FileAssessmentId(String);

pub(crate) struct CapabilityBridge {
    gate: String,
    gate_calls: HashSet<String>,
    files: HashMap<String, FileContinuation>,
    file_sequence: u64,
    file_dispatch_sequence: u64,
    gate_lost: bool,
    file_source_lost: bool,
    pub file_source: Option<String>,
}

impl CapabilityBridge {
    pub(crate) fn new(gate: impl Into<String>) -> Self {
        Self {
            gate: gate.into(),
            gate_calls: HashSet::new(),
            files: HashMap::new(),
            file_sequence: 0,
            file_dispatch_sequence: 0,
            gate_lost: false,
            file_source_lost: false,
            file_source: None,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.gate_calls.clear();
        self.files.clear();
    }

    pub(crate) fn translate_emit(
        &mut self,
        body: Map<String, Value>,
    ) -> Result<Vec<Map<String, Value>>, &'static str> {
        const RETIRED_MARKER: &str = "workflow_node";
        const REJECTION: &str =
            "tool.invoke no longer accepts `workflow_node`; use the workflow action endpoint";
        Ok(match body.get("kind").and_then(Value::as_str) {
            Some(TOOL_CANCEL) => self.translate_cancel(&body),
            Some(TOOL_INVOKE) if body.contains_key(RETIRED_MARKER) => return Err(REJECTION),
            Some(TOOL_INVOKE) => {
                if body
                    .get("args")
                    .and_then(Value::as_object)
                    .is_some_and(|request| request.contains_key(RETIRED_MARKER))
                {
                    return Err(REJECTION);
                }
                if self.gate_lost {
                    return Err("Tool gate unavailable");
                }
                let mut request = gate_invoke(&self.gate, &body);
                if self.file_source.is_some()
                    && body
                        .get("args")
                        .and_then(|args| args.get("file_continuation"))
                        == Some(&Value::Bool(true))
                {
                    self.register_file(&mut request)?;
                } else if self.file_source.is_some() {
                    if let Some(id) = request.get("id").and_then(Value::as_str) {
                        self.gate_calls.insert(id.to_owned());
                    }
                }
                vec![request]
            }
            _ => vec![body],
        })
    }

    fn register_file(&mut self, request: &mut Map<String, Value>) -> Result<(), &'static str> {
        if self.gate_lost {
            return Err("File approval service or executor unavailable");
        }
        let invalid = "invalid file continuation provenance";
        let id = request.get("id").and_then(Value::as_str).ok_or(invalid)?;
        let name = request
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| matches!(*name, "read_file" | "read_image" | "write_file"))
            .ok_or(invalid)?;
        let from = request.get("from").ok_or(invalid)?;
        let invocation = request.get("invocation").ok_or(invalid)?;
        if invocation.get("actor_id") != Some(from)
            || invocation.get("capability_id").and_then(Value::as_str) != Some(id)
            || self.files.contains_key(id)
        {
            return Err(invalid);
        }
        self.files.insert(
            id.to_owned(),
            FileContinuation {
                name: name.to_owned(),
                from: from.clone(),
                invocation: invocation.clone(),
                phase: FilePhase::Deciding {
                    subscribed: true,
                    selection: None,
                },
            },
        );
        self.file_sequence += 1;
        request.insert("file_approval".into(), self.file_sequence.into());
        Ok(())
    }

    // The gate selects the current advertised owner for this occurrence.
    pub(crate) fn select_file(
        &mut self,
        source: &str,
        kind: &str,
        body: &Map<String, Value>,
    ) -> Option<String> {
        let file_source = self.file_source.as_deref()?;
        if source != self.gate || kind != format!("{file_source}.tool.prepare") {
            return None;
        }
        let id = body.get("file_approval_id")?.as_str()?;
        let assessment_id = body
            .get("id")?
            .as_str()
            .filter(|value| !value.is_empty() && *value != id)?;
        let file = self.files.get_mut(id)?;
        let FilePhase::Deciding {
            subscribed,
            selection,
        } = &mut file.phase
        else {
            return None;
        };
        if selection.is_some() {
            return None;
        }
        *selection = Some(FileAssessmentId(assessment_id.to_owned()));
        if self.file_source_lost {
            let subscribed = *subscribed;
            self.files.remove(id);
            return subscribed.then(|| id.to_owned());
        }
        None
    }

    pub(crate) fn file_allowed(
        &mut self,
        source: &str,
        body: &Map<String, Value>,
    ) -> Option<Map<String, Value>> {
        if source != self.gate {
            return None;
        }
        let id = body.get("id")?.as_str()?;
        let args = body.get("args")?;
        let continuation = self.files.get_mut(id)?;
        let FilePhase::Deciding {
            subscribed,
            selection: Some(assessment),
        } = &continuation.phase
        else {
            return None;
        };
        self.file_dispatch_sequence += 1;
        let mut command = Map::from_iter([
            (
                "kind".into(),
                format!("{}.file.execute", self.file_source.as_deref()?).into(),
            ),
            ("id".into(), id.into()),
            ("name".into(), continuation.name.clone().into()),
            ("from".into(), continuation.from.clone()),
            ("invocation".into(), continuation.invocation.clone()),
            ("args".into(), args.clone()),
            ("sequence".into(), self.file_dispatch_sequence.into()),
            ("subscribed".into(), (*subscribed).into()),
        ]);
        if continuation.name == "write_file" {
            command.insert("preparation_id".into(), assessment.0.clone().into());
        }
        if *subscribed {
            continuation.phase = FilePhase::Dispatched;
        } else {
            self.files.remove(id);
        }
        Some(command)
    }

    pub(crate) fn accept_tool_result(&mut self, source: &str, id: &str) -> bool {
        let Some(file) = self.files.get(id) else {
            if self.gate_calls.contains(id) {
                return source == self.gate && self.gate_calls.remove(id);
            }
            return Some(source) != self.file_source.as_deref();
        };
        let (expected, subscribed) = match file.phase {
            FilePhase::Deciding { subscribed, .. } => (self.gate.as_str(), subscribed),
            FilePhase::Dispatched => (self.file_source.as_deref().unwrap_or_default(), true),
        };
        if source != expected {
            return false;
        }
        self.files.remove(id);
        subscribed
    }

    pub(crate) fn file_service_lost(&mut self, peer: &str) -> Vec<(String, bool, bool)> {
        if peer == self.gate {
            self.gate_lost = true;
        }
        let source_lost = Some(peer) == self.file_source.as_deref();
        if source_lost {
            self.file_source_lost = true;
        }
        let mut settle = Vec::new();
        if peer == self.gate {
            settle.extend(self.gate_calls.drain().map(|id| (id, true, true)));
        }
        self.files.retain(|id, file| match file.phase {
            FilePhase::Deciding {
                subscribed,
                ref selection,
            } if peer == self.gate || (source_lost && selection.is_some()) => {
                settle.push((id.clone(), subscribed, peer == self.gate));
                false
            }
            // The Lua source remains live after native backend loss. Its
            // accepted requests settle via the actions authority, not here.
            _ => true,
        });
        settle.sort_unstable();
        settle
    }

    fn translate_cancel(&mut self, body: &Map<String, Value>) -> Vec<Map<String, Value>> {
        let Some(request_id) = body.get("id").and_then(Value::as_str) else {
            return Vec::new();
        };
        if let Some(file) = self.files.get_mut(request_id) {
            match &mut file.phase {
                FilePhase::Deciding { subscribed, .. } => {
                    *subscribed = false;
                    return vec![gate_cancel(&self.gate, request_id)];
                }
                FilePhase::Dispatched => {
                    self.files.remove(request_id);
                    return vec![Map::from_iter([
                        (
                            "kind".into(),
                            format!(
                                "{}.file.detach",
                                self.file_source.as_deref().unwrap_or_default()
                            )
                            .into(),
                        ),
                        ("id".into(), request_id.into()),
                    ])];
                }
            }
        }
        self.gate_calls.remove(request_id);
        vec![gate_cancel(&self.gate, request_id)]
    }
}
fn gate_invoke(gate: &str, body: &Map<String, Value>) -> Map<String, Value> {
    let request = body
        .get("args")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut out = Map::new();
    out.insert("kind".into(), Value::String(format!("{gate}.tool.invoke")));
    if let Some(id) = body.get("id").and_then(Value::as_str) {
        out.insert("id".into(), Value::String(id.to_owned()));
    }
    if let Some(from) = body.get("from").and_then(Value::as_str) {
        out.insert("from".into(), Value::String(from.to_owned()));
    }
    if let Some(invocation @ Value::Object(_)) = body.get("invocation") {
        out.insert("invocation".into(), invocation.clone());
    }
    if let Some(name) = body
        .get("name")
        .or_else(|| request.get("name"))
        .and_then(Value::as_str)
    {
        out.insert("name".into(), Value::String(name.to_owned()));
    }
    let args = match request.get("args") {
        Some(inner @ Value::Object(_)) => inner.clone(),
        _ => Value::Object(request.clone()),
    };
    out.insert("args".into(), args);
    for key in ["allowlist", "request_local_tools", "approval_policy"] {
        if let Some(value) = request.get(key).filter(|value| !value.is_null()) {
            out.insert(key.into(), value.clone());
        }
    }
    out
}

fn gate_cancel(gate: &str, id: &str) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("kind".into(), Value::String(format!("{gate}.tool.cancel")));
    out.insert("id".into(), Value::String(id.to_owned()));
    out
}

#[cfg(test)]
mod file_continuation_tests {
    use super::*;
    use serde_json::json;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn configured_file_source_preserves_approval_and_provenance() {
        let mut bridge = CapabilityBridge::new("gate");
        bridge.file_source = Some("files".into());
        let invocation = json!({"run_id":"run-1", "actor_id":"worker", "capability_id":"cap-1"});
        let invoke = json!({
            "kind":"tool.invoke", "id":"cap-1", "name":"write_file", "from":"worker",
            "invocation":invocation,
            "args":{"args":{"path":"fixture.txt"}, "approval_policy":"ReadOnly"}
        });
        for marker in [None, Some(json!(false)), Some(json!("true"))] {
            let mut ordinary = invoke.clone();
            if let Some(marker) = marker {
                ordinary["args"]["file_continuation"] = marker;
            }
            let outgoing = bridge.translate_emit(object(ordinary)).unwrap();
            assert!(!outgoing[0].contains_key("file_approval"));
            assert!(!bridge.accept_tool_result("files", "cap-1"));
            assert!(bridge.accept_tool_result("gate", "cap-1"));
        }

        let mut prepared = invoke;
        prepared["args"]["file_continuation"] = json!(true);
        let mut bad = prepared.clone();
        bad["invocation"]["capability_id"] = json!("other");
        assert_eq!(
            bridge.translate_emit(object(bad)),
            Err("invalid file continuation provenance")
        );
        let outgoing = bridge.translate_emit(object(prepared)).unwrap();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0]["kind"], "gate.tool.invoke");
        assert_eq!(outgoing[0]["file_approval"], 1);
        assert_eq!(outgoing[0]["approval_policy"], "ReadOnly");
        assert_eq!(outgoing[0]["invocation"], invocation);

        let selection = object(json!({"file_approval_id":"cap-1", "id":"assessment-1"}));
        let allowed = object(json!({"id":"cap-1", "args":{"path":"prepared.txt"}}));
        assert!(!bridge.accept_tool_result("files", "cap-1"));
        assert!(bridge
            .select_file("other", "files.tool.prepare", &selection)
            .is_none());
        assert!(bridge.file_allowed("gate", &allowed).is_none());
        bridge.select_file(
            "gate",
            "files.tool.prepare",
            &object(json!({"file_approval_id":"cap-1", "id":"cap-1"})),
        );
        assert!(bridge.file_allowed("gate", &allowed).is_none());
        bridge.select_file("gate", "files.tool.prepare", &selection);
        bridge.select_file(
            "gate",
            "files.tool.prepare",
            &object(json!({"file_approval_id":"cap-1", "id":"different"})),
        );
        assert!(bridge.file_allowed("other", &allowed).is_none());
        assert_eq!(
            bridge.file_allowed("gate", &allowed),
            Some(object(json!({
                "kind":"files.file.execute", "id":"cap-1", "name":"write_file", "from":"worker",
                "invocation":invocation, "args":{"path":"prepared.txt"}, "sequence":1,
                "subscribed":true, "preparation_id":"assessment-1"
            })))
        );
        assert!(bridge.file_allowed("gate", &allowed).is_none());
        assert!(!bridge.accept_tool_result("gate", "cap-1"));
        assert!(!bridge.accept_tool_result("other", "cap-1"));
        assert!(bridge.accept_tool_result("files", "cap-1"));
    }
}
