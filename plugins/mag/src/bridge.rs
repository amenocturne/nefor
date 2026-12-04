// Capability bridge between the kernel's generic capability protocol and the
// canonical provider/tool protocols on the bus.
//
// Provider calls cross MAG as thin conversation-manager commands. The manager
// owns durable conversation state and relays public provider events; MAG never
// serializes a request transcript or provider-specific protocol onto the bus.
// Model tool calls keep the tool-gate rewrite; a declared action request uses
// the shared actions endpoint instead.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

pub(crate) const ACTION_CLASS: &str = "action";
pub(crate) const ACTION_REQUEST: &str = "action.request";
pub(crate) const ACTION_CANCEL: &str = "action.cancel";
pub(crate) const ACTION_RESULT: &str = "action.result";
pub(crate) const ACTION_STREAM: &str = "action.stream";

const TOOL_INVOKE: &str = "tool.invoke";
const TOOL_CANCEL: &str = "tool.cancel";
const PROVIDER_INVOKE_REQUEST: &str = "conversation.provider.invoke.request";
const PROVIDER_CANCEL_REQUEST: &str = "conversation.provider.cancel.request";
const PROVIDER_EVENT: &str = "conversation.provider.event";
const CONVERSATION_MANAGER: &str = "conversation-manager";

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
    Dispatched {
        assessment: FileAssessmentId,
    },
}

struct FileAssessmentId(String);

/// Private owner input, not an NCP message. The cutoff transport must bind
/// the expected native connection before enqueueing execute, and only pass
/// an authenticated terminal from that connection here inside cutoff.
pub(crate) struct PreparedWriteCompletion<'a> {
    invocation: &'a Value,
    assessment: FileAssessmentId,
    output: &'a str,
}

impl<'a> PreparedWriteCompletion<'a> {
    pub(crate) fn from_drain(
        invocation: &'a Value,
        terminal: &'a nefor_protocol::prepared_write_drain::Terminal,
    ) -> Self {
        Self {
            invocation,
            assessment: FileAssessmentId(terminal.assessment.clone()),
            output: &terminal.output,
        }
    }

    #[allow(dead_code, reason = "fixture for the native terminal correlation")]
    pub(crate) fn from_native_success(
        invocation: &'a Value,
        body: &'a Map<String, Value>,
    ) -> Option<Self> {
        // Native errors are unclassified strings, including I/O errors after
        // mutation. They cannot establish a determinate write outcome here.
        if body.len() != 3 || body.get("kind")?.as_str()? != "basic-tools.write.result" {
            return None;
        }
        let id = body.get("id")?.as_str()?.to_owned();
        let output = body.get("output")?.as_str().filter(|s| !s.is_empty())?;
        Some(Self {
            invocation,
            assessment: FileAssessmentId(id),
            output,
        })
    }
}

struct PendingProvider {
    provider: String,
    structured_output: bool,
    tool_calls: Vec<Value>,
}

/// A terminal provider response ready for `kernel.bus_response`.
pub(crate) struct ProviderReply {
    pub request_id: String,
    pub result: Option<Value>,
    pub error: Option<String>,
}

/// Provider request ownership keyed by canonical correlation id, plus the
/// composition-owned tool-gate and actions targets.
pub(crate) struct CapabilityBridge {
    pending_providers: HashMap<String, PendingProvider>,
    gate: String,
    actions: String,
    pending_actions: HashSet<String>,
    gate_calls: HashSet<String>,
    files: HashMap<String, FileContinuation>,
    file_sequence: u64,
    file_dispatch_sequence: u64,
    gate_lost: bool,
    file_source_lost: bool,
    pub file_source: Option<String>,
}

impl CapabilityBridge {
    pub(crate) fn new(gate: impl Into<String>, actions: impl Into<String>) -> Self {
        Self {
            pending_providers: HashMap::new(),
            gate: gate.into(),
            actions: actions.into(),
            pending_actions: HashSet::new(),
            gate_calls: HashSet::new(),
            files: HashMap::new(),
            file_sequence: 0,
            file_dispatch_sequence: 0,
            gate_lost: false,
            file_source_lost: false,
            file_source: None,
        }
    }

    pub(crate) fn forget(&mut self, request_id: &str) {
        self.pending_providers.remove(request_id);
        self.pending_actions.remove(request_id);
        self.gate_calls.remove(request_id);
        self.files.remove(request_id);
    }

    pub(crate) fn clear(&mut self) {
        self.pending_providers.clear();
        self.pending_actions.clear();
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
            Some(TOOL_INVOKE)
                if body.get("class").and_then(Value::as_str) == Some(ACTION_CLASS) =>
            {
                self.action_request(body)
            }
            Some(TOOL_INVOKE) if is_provider_invoke(&body) => self.translate_provider_invoke(body),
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
            continuation.phase = FilePhase::Dispatched {
                assessment: FileAssessmentId(assessment.0.clone()),
            };
        } else {
            self.files.remove(id);
        }
        Some(command)
    }

    pub(crate) fn record_prepared_write<T, E>(
        &mut self,
        completion: PreparedWriteCompletion<'_>,
        record: impl FnOnce(&str, &str) -> Result<Option<T>, E>,
    ) -> Result<Option<T>, E> {
        let Some(id) = completion
            .invocation
            .get("capability_id")
            .and_then(Value::as_str)
        else {
            return Ok(None);
        };
        let Some(file) = self.files.get(id) else {
            return Ok(None);
        };
        let FilePhase::Dispatched { assessment } = &file.phase else {
            return Ok(None);
        };
        if file.name != "write_file"
            || &file.invocation != completion.invocation
            || assessment.0 != completion.assessment.0
        {
            return Ok(None);
        }
        let recorded = record(id, completion.output);
        // Fail closed on a recording error: it may already have written the slot.
        if !matches!(recorded, Ok(None)) {
            self.files.remove(id);
        }
        recorded
    }

    pub(crate) fn live_write_acceptance(
        &self,
        source: &str,
        id: &str,
        body: &Map<String, Value>,
    ) -> Option<nefor_protocol::prepared_write_drain::LiveAccepted> {
        let file = self.files.get(id)?;
        let FilePhase::Dispatched { assessment } = &file.phase else {
            return None;
        };
        if Some(source) != self.file_source.as_deref()
            || file.name != "write_file"
            || body.get("name")?.as_str()? != "write_file"
            || body.contains_key("error")
        {
            return None;
        }
        let output = body.get("output")?.as_str()?;
        if output.is_empty() || output.len() > 16 * 1024 {
            return None;
        }
        Some(nefor_protocol::prepared_write_drain::LiveAccepted {
            assessment: assessment.0.clone(),
            capability_id: id.into(),
            output: output.into(),
        })
    }

    pub fn accept_tool_result(&mut self, source: &str, id: &str) -> bool {
        let Some(file) = self.files.get(id) else {
            if self.gate_calls.contains(id) {
                return source == self.gate && self.gate_calls.remove(id);
            }
            return Some(source) != self.file_source.as_deref();
        };
        let (expected, subscribed) = match file.phase {
            FilePhase::Deciding { subscribed, .. } => (self.gate.as_str(), subscribed),
            FilePhase::Dispatched { .. } => (self.file_source.as_deref().unwrap_or_default(), true),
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

    fn action_request(&mut self, mut body: Map<String, Value>) -> Vec<Map<String, Value>> {
        if let Some(id) = body.get("id").and_then(Value::as_str) {
            self.pending_actions.insert(id.to_owned());
        }
        body.insert("kind".into(), Value::String(ACTION_REQUEST.into()));
        body.insert("executor".into(), Value::String(self.actions.clone()));
        body.remove("class");
        if let Some(operation) = body.remove("name") {
            body.insert("operation".into(), operation);
        }
        vec![body]
    }

    pub(crate) fn owns_action(&self, id: &str) -> bool {
        self.pending_actions.contains(id)
    }

    pub(crate) fn action_reply(
        &mut self,
        source: &str,
        caller: &str,
        body: &Map<String, Value>,
        terminal: bool,
    ) -> bool {
        if source != self.actions || body.get("caller").and_then(Value::as_str) != Some(caller) {
            return false;
        }
        let Some(id) = body.get("id").and_then(Value::as_str) else {
            return false;
        };
        if terminal {
            self.pending_actions.remove(id)
        } else {
            self.owns_action(id)
        }
    }

    fn translate_provider_invoke(&mut self, body: Map<String, Value>) -> Vec<Map<String, Value>> {
        let Some(request_id) = body.get("id").and_then(Value::as_str) else {
            return vec![body];
        };
        let Some(provider) = body.get("name").and_then(Value::as_str) else {
            return vec![body];
        };
        let request_id = request_id.to_owned();
        let provider = provider.to_owned();
        let args = body
            .get("args")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut request = Map::new();
        request.insert("kind".into(), Value::String(PROVIDER_INVOKE_REQUEST.into()));
        request.insert("provider".into(), Value::String(provider.clone()));
        request.insert("request_id".into(), Value::String(request_id.clone()));
        for key in [
            "conversation_id",
            "model",
            "reasoning_effort",
            "provider_options",
            "tools",
            "output_schema",
            "tool_specs",
            "approval_policy",
            "context_watermark",
            "notice_id",
            "epoch_id",
        ] {
            if let Some(value) = args.get(key).filter(|value| !value.is_null()) {
                request.insert(key.into(), value.clone());
            }
        }
        if let Some(invocation @ Value::Object(_)) = body.get("invocation") {
            request.insert("invocation".into(), invocation.clone());
        }

        let structured_output = request
            .get("output_schema")
            .is_some_and(|value| !value.is_null());
        self.pending_providers.insert(
            request_id,
            PendingProvider {
                provider,
                structured_output,
                tool_calls: Vec::new(),
            },
        );
        vec![request]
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
                FilePhase::Dispatched { .. } => {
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
        if self.pending_actions.remove(request_id) {
            return vec![Map::from_iter([
                ("kind".into(), Value::String(ACTION_CANCEL.into())),
                ("executor".into(), Value::String(self.actions.clone())),
                ("id".into(), Value::String(request_id.to_owned())),
            ])];
        }
        if let Some(pending) = self.pending_providers.remove(request_id) {
            let mut out = Map::new();
            out.insert("kind".into(), Value::String(PROVIDER_CANCEL_REQUEST.into()));
            out.insert("provider".into(), Value::String(pending.provider));
            out.insert("request_id".into(), Value::String(request_id.to_owned()));
            return vec![out];
        }
        self.gate_calls.remove(request_id);
        vec![gate_cancel(&self.gate, request_id)]
    }

    /// Identify an event belonging to an open provider request. This uses the
    /// exact event channel derived from request ownership, not provider-specific
    /// event suffixes.
    pub(crate) fn provider_request_id<'a>(
        &'a self,
        source: &str,
        kind: &str,
        body: &'a Map<String, Value>,
    ) -> Option<&'a str> {
        let request_id = body.get("request_id").and_then(Value::as_str)?;
        let pending = self.pending_providers.get(request_id)?;
        let provider_matches =
            body.get("provider").and_then(Value::as_str) == Some(pending.provider.as_str());
        (source == CONVERSATION_MANAGER && kind == PROVIDER_EVENT && provider_matches)
            .then_some(request_id)
    }

    /// Inclusion is reported by the registered provider edge after lowering,
    /// not by the manager's normal response relay. It never closes a request.
    pub(crate) fn context_inclusion_request_id<'a>(
        &'a self,
        source: &str,
        kind: &str,
        body: &'a Map<String, Value>,
    ) -> Option<&'a str> {
        if kind != "conversation.provider.context_included" {
            return None;
        }
        let request_id = body.get("request_id").and_then(Value::as_str)?;
        let pending = self.pending_providers.get(request_id)?;
        (source == pending.provider
            && body.get("provider").and_then(Value::as_str) == Some(pending.provider.as_str()))
        .then_some(request_id)
    }

    pub(crate) fn is_structured_request(&self, request_id: &str) -> bool {
        self.pending_providers
            .get(request_id)
            .is_some_and(|pending| pending.structured_output)
    }

    /// Record non-terminal provider data or consume a terminal event. Unknown,
    /// late, and cross-provider events are ignored.
    pub(crate) fn take_reply(
        &mut self,
        kind: &str,
        body: &Map<String, Value>,
    ) -> Option<ProviderReply> {
        let request_id = self
            .provider_request_id(CONVERSATION_MANAGER, kind, body)?
            .to_owned();
        let event = body.get("event").and_then(Value::as_str)?;

        if event == "tool_call" {
            let call = provider_tool_call(body);
            self.pending_providers
                .get_mut(&request_id)?
                .tool_calls
                .push(call);
            return None;
        }
        if !matches!(
            event,
            "completed" | "result" | "failed" | "error" | "interrupted"
        ) {
            return None;
        }

        let pending = self.pending_providers.remove(&request_id)?;
        if matches!(event, "failed" | "error" | "interrupted") {
            let error = body
                .get("error")
                .and_then(|error| {
                    error
                        .as_str()
                        .or_else(|| error.get("message").and_then(Value::as_str))
                })
                .or_else(|| body.get("message").and_then(Value::as_str))
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if event == "interrupted" {
                        "provider completion interrupted".to_owned()
                    } else {
                        "provider completion error".to_owned()
                    }
                });
            return Some(ProviderReply {
                request_id,
                result: None,
                error: Some(error),
            });
        }

        let mut result = body
            .get("result")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(|| provider_result(body));
        if !pending.tool_calls.is_empty() && !result.contains_key("tool_calls") {
            result.insert("tool_calls".into(), Value::Array(pending.tool_calls));
        }
        Some(ProviderReply {
            request_id,
            result: Some(Value::Object(result)),
            error: None,
        })
    }
}

fn is_provider_invoke(body: &Map<String, Value>) -> bool {
    body.get("class").and_then(Value::as_str) == Some("provider")
}

fn provider_tool_call(body: &Map<String, Value>) -> Value {
    let mut call = Map::new();
    for key in ["id", "name", "arguments"] {
        if let Some(value) = body.get(key) {
            call.insert(key.into(), value.clone());
        }
    }
    Value::Object(call)
}

fn provider_result(body: &Map<String, Value>) -> Map<String, Value> {
    let mut result = Map::new();
    for key in [
        "text",
        "reasoning",
        "finish_reason",
        "tool_calls",
        "provider_context",
    ] {
        if let Some(value) = body.get(key) {
            result.insert(key.into(), value.clone());
        }
    }
    result
}

/// Preserve the existing tool-gate invocation translation.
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
        let mut bridge = CapabilityBridge::new("gate", "actions");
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
