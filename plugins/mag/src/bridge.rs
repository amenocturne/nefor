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

pub const ACTION_CLASS: &str = "action";
pub const ACTION_REQUEST: &str = "action.request";
pub const ACTION_CANCEL: &str = "action.cancel";
pub const ACTION_RESULT: &str = "action.result";
pub const ACTION_STREAM: &str = "action.stream";

const TOOL_INVOKE: &str = "tool.invoke";
const TOOL_CANCEL: &str = "tool.cancel";
const PROVIDER_INVOKE_REQUEST: &str = "conversation.provider.invoke.request";
const PROVIDER_CANCEL_REQUEST: &str = "conversation.provider.cancel.request";
const PROVIDER_EVENT: &str = "conversation.provider.event";
const CONVERSATION_MANAGER: &str = "conversation-manager";

pub const FILE_ALLOWED: &str = "tool.file_allowed";
const FILE_SOURCE: &str = "basic-tools";

// A node's right to dispatch once outlives its subscription. No Lua actor,
// run context, or original argument payload is retained here.
struct FileContinuation {
    name: String,
    from: Value,
    invocation: Value,
    phase: FilePhase,
}

enum FilePhase {
    Deciding { subscribed: bool },
    Dispatched,
}

struct PendingProvider {
    provider: String,
    structured_output: bool,
    tool_calls: Vec<Value>,
}

/// A terminal provider response ready for `kernel.bus_response`.
pub struct ProviderReply {
    pub request_id: String,
    pub result: Option<Value>,
    pub error: Option<String>,
}

/// Provider request ownership keyed by canonical correlation id, plus the
/// composition-owned tool-gate and actions targets.
pub struct CapabilityBridge {
    pending_providers: HashMap<String, PendingProvider>,
    gate: String,
    actions: String,
    pending_actions: HashSet<String>,
    files: HashMap<String, FileContinuation>,
    file_sequence: u64,
    file_dispatch_sequence: u64,
    gate_lost: bool,
    file_source_lost: bool,
}

impl CapabilityBridge {
    pub fn new(gate: impl Into<String>, actions: impl Into<String>) -> Self {
        Self {
            pending_providers: HashMap::new(),
            gate: gate.into(),
            actions: actions.into(),
            pending_actions: HashSet::new(),
            files: HashMap::new(),
            file_sequence: 0,
            file_dispatch_sequence: 0,
            gate_lost: false,
            file_source_lost: false,
        }
    }

    pub fn forget(&mut self, request_id: &str) {
        self.pending_providers.remove(request_id);
        self.pending_actions.remove(request_id);
        self.files.remove(request_id);
    }

    pub fn clear(&mut self) {
        self.pending_providers.clear();
        self.pending_actions.clear();
        self.files.clear();
    }

    pub fn translate_emit(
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
                let mut request = gate_invoke(&self.gate, &body);
                if body
                    .get("args")
                    .and_then(|args| args.get("file_continuation"))
                    == Some(&Value::Bool(true))
                {
                    self.register_file(&mut request)?;
                    if let Some(assessment) = file_assessment(&request) {
                        return Ok(vec![request, assessment]);
                    }
                }
                vec![request]
            }
            _ => vec![body],
        })
    }

    fn register_file(&mut self, request: &mut Map<String, Value>) -> Result<(), &'static str> {
        if self.gate_lost || self.file_source_lost {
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
                phase: FilePhase::Deciding { subscribed: true },
            },
        );
        self.file_sequence += 1;
        request.insert("file_approval".into(), self.file_sequence.into());
        Ok(())
    }

    pub fn file_allowed(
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
        let FilePhase::Deciding { subscribed } = continuation.phase else {
            return None;
        };
        self.file_dispatch_sequence += 1;
        let command = Map::from_iter([
            ("kind".into(), "basic-tools.file.execute".into()),
            ("id".into(), id.into()),
            ("name".into(), continuation.name.clone().into()),
            ("from".into(), continuation.from.clone()),
            ("invocation".into(), continuation.invocation.clone()),
            ("args".into(), args.clone()),
            ("sequence".into(), self.file_dispatch_sequence.into()),
            ("subscribed".into(), subscribed.into()),
        ]);
        if subscribed {
            continuation.phase = FilePhase::Dispatched;
        } else {
            self.files.remove(id);
        }
        Some(command)
    }

    pub fn accept_tool_result(&mut self, source: &str, id: &str) -> bool {
        let Some(file) = self.files.get(id) else {
            return source != FILE_SOURCE;
        };
        let (expected, subscribed) = match file.phase {
            FilePhase::Deciding { subscribed } => (self.gate.as_str(), subscribed),
            FilePhase::Dispatched => (FILE_SOURCE, true),
        };
        if source != expected {
            return false;
        }
        self.files.remove(id);
        subscribed
    }

    pub fn file_service_lost(&mut self, peer: &str) -> Vec<String> {
        if peer == self.gate {
            self.gate_lost = true;
        }
        if peer == FILE_SOURCE {
            self.file_source_lost = true;
        }
        let mut settle = Vec::new();
        self.files.retain(|id, file| match file.phase {
            FilePhase::Deciding { subscribed } if peer == self.gate || peer == FILE_SOURCE => {
                if subscribed {
                    settle.push(id.clone());
                }
                false
            }
            FilePhase::Dispatched if peer == FILE_SOURCE => {
                settle.push(id.clone());
                false
            }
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

    pub fn owns_action(&self, id: &str) -> bool {
        self.pending_actions.contains(id)
    }

    pub fn action_reply(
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
                FilePhase::Deciding { subscribed } => {
                    *subscribed = false;
                    return vec![gate_cancel(&self.gate, request_id)];
                }
                FilePhase::Dispatched => {
                    self.files.remove(request_id);
                    return vec![Map::from_iter([
                        ("kind".into(), "basic-tools.file.detach".into()),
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
        vec![gate_cancel(&self.gate, request_id)]
    }

    /// Identify an event belonging to an open provider request. This uses the
    /// exact event channel derived from request ownership, not provider-specific
    /// event suffixes.
    pub fn provider_request_id<'a>(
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
    pub fn context_inclusion_request_id<'a>(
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

    pub fn is_structured_request(&self, request_id: &str) -> bool {
        self.pending_providers
            .get(request_id)
            .is_some_and(|pending| pending.structured_output)
    }

    /// Record non-terminal provider data or consume a terminal event. Unknown,
    /// late, and cross-provider events are ignored.
    pub fn take_reply(&mut self, kind: &str, body: &Map<String, Value>) -> Option<ProviderReply> {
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

fn file_assessment(request: &Map<String, Value>) -> Option<Map<String, Value>> {
    let name = request.get("name")?;
    if !request.get("allowlist")?.as_array()?.contains(name) {
        return None;
    }
    let id = request.get("id")?.as_str()?;
    Some(Map::from_iter([
        ("kind".into(), "basic-tools.file.assess".into()),
        ("id".into(), format!("file-assessment/{id}").into()),
        ("name".into(), name.clone()),
        ("args".into(), request.get("args")?.clone()),
        (
            "approval_policy".into(),
            request.get("approval_policy")?.clone(),
        ),
    ]))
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
