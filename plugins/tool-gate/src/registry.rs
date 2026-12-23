//! The tools the sources advertise, published as the one list that callers
//! see.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::messages::text;
use crate::policy::ApprovalPolicy;

/// By tool name, which is also the order the tools are published in.
#[derive(Default)]
pub(crate) struct Registry(BTreeMap<String, Tool>);

struct Tool {
    source: String,
    /// The provider that advertised it also runs it: it is published, and
    /// never called through the gate.
    provider_native: bool,
    /// A step for declared workflows, never offered to an agent.
    workflow_only: bool,
    published: Value,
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
        Some(match replaced {
            Ok(()) => self.registered(),
            Err(message) => {
                tracing::error!(?source, %message, "tools.advertise rejected");
                json!({
                    "kind": "tool-gate.advertise_error",
                    "source": source.unwrap_or_default(),
                    "message": message,
                })
            }
        })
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
        let actions: Vec<_> = self
            .0
            .iter()
            .filter(|(_, tool)| tool.workflow_only)
            .collect();
        if !actions.is_empty() {
            body["workflow_actions"] = actions.iter().map(|(name, _)| name.as_str()).collect();
        }
        body
    }

    fn offered(&self) -> impl Iterator<Item = (&String, &Tool)> {
        self.0.iter().filter(|(_, tool)| !tool.workflow_only)
    }

    /// The source that runs `name` for this caller, or why there is none.
    ///
    /// A name outside `allowlist` and a name nobody advertises get the same
    /// answer: the caller learns which tools it can call, not which exist.
    /// `request_local` names tools of the caller's own that the gate never
    /// routes. `libs.tool` words the same message for a single source.
    pub(crate) fn source_of(
        &self,
        name: &str,
        allowlist: Option<&[&str]>,
        request_local: &[&str],
    ) -> Result<&str, String> {
        let offered = |name: &str| self.0.get(name).filter(|tool| !tool.workflow_only);
        if allowlist.is_none_or(|names| names.contains(&name)) {
            if let Some(tool) = offered(name) {
                let source = &tool.source;
                if tool.provider_native {
                    return Err(format!(
                        "tool `{name}` is provider-native to `{source}` and cannot be invoked through tool-gate"
                    ));
                }
                return Ok(source);
            }
        }
        // In the order the caller's model was offered them.
        let mut callable: Vec<&str> = Vec::new();
        let routed: Vec<&str> = match allowlist {
            Some(names) => names
                .iter()
                .copied()
                .filter(|name| offered(name).is_some())
                .collect(),
            None => self.offered().map(|(name, _)| name.as_str()).collect(),
        };
        for name in routed.iter().chain(request_local) {
            if !callable.contains(name) {
                callable.push(name);
            }
        }
        Err(if callable.is_empty() {
            format!("unknown tool `{name}`; no tools are available")
        } else {
            format!(
                "unknown tool `{name}`; available tools: {}",
                callable.join(", ")
            )
        })
    }
}

impl Tool {
    fn read(source: &str, value: &Value) -> Result<(String, Self), String> {
        let name = text(value, "name")
            .filter(|name| !name.trim().is_empty())
            .ok_or("tool name must be a non-empty string")?;
        let display = value
            .get("display")
            .ok_or_else(|| format!("tool missing display contract: {name}"))?;
        let provider_native = provider_native(value.get("execution"), source)
            .map_err(|problem| format!("invalid execution for {name}: {problem}"))?;
        let policy_descriptions = policy_descriptions(value.get("policy_descriptions"))
            .map_err(|problem| format!("invalid policy_descriptions for {name}: {problem}"))?;
        let workflow_only = match value.get("workflow_only") {
            None => false,
            Some(Value::Bool(true)) if provider_native => {
                return Err(format!(
                    "workflow_only tool `{name}` must use routed execution"
                ));
            }
            Some(Value::Bool(true)) => true,
            Some(_) => {
                return Err(format!(
                    "workflow_only for `{name}` must be true when present"
                ))
            }
        };
        let mut published = json!({
            "name": name,
            "owner": source,
            "description": text(value, "description").unwrap_or_default(),
            "parameters": value.get("parameters").unwrap_or(&json!({})),
            "display": display,
            "execution": value.get("execution").unwrap_or(&json!({ "kind": "routed" })),
        });
        if let Some(descriptions) = policy_descriptions {
            published["policy_descriptions"] = descriptions.clone();
        }
        let tool = Self {
            source: source.to_owned(),
            provider_native,
            workflow_only,
            published,
        };
        Ok((name.to_owned(), tool))
    }
}

/// Whether the advertising provider runs the tool itself. A tool that does
/// not say is routed through the gate.
fn provider_native(execution: Option<&Value>, source: &str) -> Result<bool, String> {
    let Some(execution) = execution else {
        return Ok(false);
    };
    let fields = execution.as_object().ok_or("execution must be an object")?;
    if fields
        .keys()
        .any(|field| field != "kind" && field != "provider")
    {
        return Err("execution has unknown field".into());
    }
    match text(execution, "kind") {
        Some("routed") if fields.contains_key("provider") => {
            Err("routed execution must not declare provider".into())
        }
        Some("routed") => Ok(false),
        Some("provider_native") => {
            let provider = text(execution, "provider")
                .filter(|provider| !provider.trim().is_empty())
                .ok_or("provider_native execution requires a non-empty provider")?;
            if provider != source {
                return Err(format!(
                    "provider_native execution provider `{provider}` must match advertising source `{source}`"
                ));
            }
            Ok(true)
        }
        _ => Err("execution.kind must be routed or provider_native".into()),
    }
}

/// Text a tool adds to its description for an agent with a given approval
/// policy. Whoever assembles the agent's request appends it.
fn policy_descriptions(value: Option<&Value>) -> Result<Option<&Value>, String> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let by_policy = value.as_object().ok_or("must be an object")?;
    for (policy, text) in by_policy {
        if ApprovalPolicy::parse(policy).is_none() {
            return Err(format!("unknown approval policy `{policy}`"));
        }
        if text.as_str().is_none_or(str::is_empty) {
            return Err(format!("text for `{policy}` must be a non-empty string"));
        }
    }
    Ok((!by_policy.is_empty()).then_some(value))
}
