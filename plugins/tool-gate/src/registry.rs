//! The tools the sources advertise, published as the one list that callers
//! see.

use std::collections::{BTreeMap, HashSet};

use serde_json::{json, Value};

use crate::messages::text;
use crate::policy::ApprovalPolicy;

/// By tool name, which is also the order the tools are published in.
#[derive(Default)]
pub(crate) struct Registry(BTreeMap<String, Tool>);

struct Tool {
    source: String,
    caller: Caller,
    published: Value,
}

/// Who may call a tool.
#[derive(PartialEq)]
enum Caller {
    /// An agent, through the gate.
    Agent,
    /// The provider that advertised it, and runs it too. It is published, and
    /// never called through the gate.
    Provider,
    /// A declared workflow. No agent is offered it.
    Workflow,
}

impl Registry {
    /// Replaces everything `source` advertised before. An advertisement with
    /// any mistake in it changes nothing.
    pub(crate) fn advertise(&mut self, body: &Value) -> Option<Value> {
        let source = text(body, "source").filter(|source| !source.trim().is_empty());
        let replaced = match (source, body.get("tools").and_then(Value::as_array)) {
            (None, _) => Err("source must be a non-empty string".to_owned()),
            (Some(source), Some(tools)) => self.replace(source, tools),
            (Some(source), None) => {
                tracing::warn!(%source, "tools.advertise has no list `tools`");
                return None;
            }
        };
        let Err(message) = replaced else {
            return Some(self.registered());
        };
        tracing::error!(?source, %message, "tools.advertise rejected");
        Some(json!({
            "kind": "tool-gate.advertise_error",
            "source": source.unwrap_or_default(),
            "message": message,
        }))
    }

    fn replace(&mut self, source: &str, advertised: &[Value]) -> Result<(), String> {
        let mut tools = BTreeMap::new();
        let mut twice = Vec::new();
        for value in advertised {
            let (name, tool) = Tool::read(source, value)?;
            if tools.contains_key(&name) {
                twice.push(name.clone());
            }
            tools.insert(name, tool);
        }
        if let Some(name) = twice.iter().min() {
            return Err(format!(
                "duplicate tool name `{name}` advertised more than once by source `{source}`"
            ));
        }
        for name in tools.keys() {
            if let Some(owner) = self.0.get(name).map(|tool| &tool.source) {
                if owner != source {
                    return Err(format!(
                        "duplicate tool name `{name}` advertised by sources `{owner}` and `{source}`"
                    ));
                }
            }
        }
        self.0.retain(|_, tool| tool.source != source);
        self.0.extend(tools);
        Ok(())
    }

    fn registered(&self) -> Value {
        let tools: Vec<_> = self.offered().map(|(_, tool)| &tool.published).collect();
        let mut body = json!({ "kind": "tool.register", "tools": tools });
        let steps = self
            .0
            .iter()
            .filter(|(_, tool)| tool.caller == Caller::Workflow);
        let steps: Vec<_> = steps.map(|(name, _)| name).collect();
        if !steps.is_empty() {
            body["workflow_actions"] = json!(steps);
        }
        body
    }

    fn offered(&self) -> impl Iterator<Item = (&String, &Tool)> {
        self.0.iter().filter(|(_, tool)| tool.is_offered())
    }

    /// The source that runs `name` for this caller, or why there is none.
    ///
    /// A name outside `allowlist` and a name nobody advertises get the same
    /// answer: the caller learns which tools it can call, not which exist.
    /// `request_local` names tools of the caller's own that the gate never
    /// routes.
    pub(crate) fn source_of(
        &self,
        name: &str,
        allowlist: Option<&[&str]>,
        request_local: &[&str],
    ) -> Result<&str, String> {
        let allowed = allowlist.is_none_or(|names| names.contains(&name));
        let tool = self.0.get(name).filter(|tool| tool.is_offered() && allowed);
        let Some(tool) = tool else {
            return Err(self.unknown_tool(name, allowlist, request_local));
        };
        let source = &tool.source;
        if tool.caller == Caller::Provider {
            return Err(format!(
                "tool `{name}` is provider-native to `{source}` and cannot be invoked through tool-gate"
            ));
        }
        Ok(source)
    }

    /// Names the tools in the order the caller's model was offered them.
    /// `libs.tool` words the same message for a single source.
    fn unknown_tool(
        &self,
        name: &str,
        allowlist: Option<&[&str]>,
        request_local: &[&str],
    ) -> String {
        let mut available: Vec<&str> = self.offered().map(|(name, _)| name.as_str()).collect();
        if let Some(names) = allowlist {
            let mut names = names.to_vec();
            names.retain(|name| available.contains(name));
            available = names;
        }
        available.extend(request_local);
        let mut listed = HashSet::new();
        available.retain(|name| listed.insert(*name));
        if available.is_empty() {
            return format!("unknown tool `{name}`; no tools are available");
        }
        let available = available.join(", ");
        format!("unknown tool `{name}`; available tools: {available}")
    }
}

impl Tool {
    /// Whether an agent may know of it.
    fn is_offered(&self) -> bool {
        self.caller != Caller::Workflow
    }

    fn read(source: &str, value: &Value) -> Result<(String, Self), String> {
        let name = text(value, "name")
            .filter(|name| !name.trim().is_empty())
            .ok_or("tool name must be a non-empty string")?;
        let display = value
            .get("display")
            .ok_or_else(|| format!("tool missing display contract: {name}"))?;
        let routed = json!({ "kind": "routed" });
        let execution = value.get("execution").unwrap_or(&routed);
        let native = json!({ "kind": "provider_native", "provider": source });
        if *execution != routed && *execution != native {
            return Err(format!(
                "invalid execution for {name}: it must be {routed} or {native}"
            ));
        }
        let descriptions = policy_descriptions(name, value)?;
        let caller = match value.get("workflow_only") {
            None if *execution == native => Caller::Provider,
            None => Caller::Agent,
            Some(Value::Bool(true)) if *execution == native => {
                return Err(format!(
                    "workflow_only tool `{name}` must use routed execution"
                ));
            }
            Some(Value::Bool(true)) => Caller::Workflow,
            Some(_) => {
                return Err(format!(
                    "workflow_only for `{name}` must be true when present"
                ));
            }
        };
        let mut published = json!({
            "name": name,
            "owner": source,
            "description": text(value, "description").unwrap_or_default(),
            "parameters": value.get("parameters").unwrap_or(&json!({})),
            "display": display,
            "execution": execution,
        });
        if let Some(descriptions) = descriptions {
            published["policy_descriptions"] = descriptions.clone();
        }
        let tool = Self {
            source: source.to_owned(),
            caller,
            published,
        };
        Ok((name.to_owned(), tool))
    }
}

/// Text a tool adds to its description for an agent with a given approval
/// policy. Whoever assembles the agent's request appends it.
fn policy_descriptions<'a>(name: &str, tool: &'a Value) -> Result<Option<&'a Value>, String> {
    let Some(descriptions) = tool.get("policy_descriptions").filter(|it| !it.is_null()) else {
        return Ok(None);
    };
    let is_text = |(policy, text): (&String, &Value)| {
        ApprovalPolicy::parse(policy).is_some() && text.as_str().is_some_and(|it| !it.is_empty())
    };
    match descriptions.as_object() {
        Some(by_policy) if by_policy.is_empty() => Ok(None),
        Some(by_policy) if by_policy.iter().all(is_text) => Ok(Some(descriptions)),
        _ => Err(format!(
            "invalid policy_descriptions for {name}: it must have texts by approval policy, \
             `ReadOnly` or `Default`"
        )),
    }
}
