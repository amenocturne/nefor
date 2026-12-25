//! What a request says to the Responses API.

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::conversation::Conversation;
use crate::response::thread_id;
use crate::tools::{self, wire_name};
use crate::{known, text, Provider};

pub(crate) struct Request {
    pub(crate) body: Map<String, Value>,
    /// The tools by the name that the service knows them by.
    pub(crate) names: HashMap<String, String>,
    /// The same for all requests of a conversation, so that the service can use what it has
    /// of it.
    pub(crate) conversation: String,
}

impl Request {
    /// The service keeps nothing, so each request brings the whole conversation.
    pub(crate) fn read(provider: &Provider, asked: &Value) -> Result<Self, String> {
        let compacts = asked["kind"] == "compaction.request";
        let model = text(asked, "model");
        if model.is_empty() {
            return Err("the request names no model".into());
        }
        let conversation = match text(asked, "conversation") {
            "" => uuid::Uuid::new_v4().to_string(),
            conversation => conversation.to_owned(),
        };
        // Another model can't read it, and gets the text.
        let mine = context(provider, &model.into(), &[]);
        let returned = |message: &Value| {
            let context = &message["provider_context"];
            let readable = ["provider", "format", "model"]
                .iter()
                .all(|field| context[*field] == mine[*field]);
            let items = context["artifact"]["items"].as_array();
            items.filter(|_| readable && !compacts).cloned()
        };
        let (instructions, mut input) = Conversation::read(asked, returned)?.into_parts();
        for item in &mut input {
            if item["type"] == "function_call" {
                item["name"] = wire_name(item["name"].as_str().unwrap_or_default()).into();
            }
        }
        if compacts {
            input.push(json!({"type": "compaction_trigger"}));
        }
        let (tools, names) = tools::read(asked)?;

        let effort = text(asked, "reasoning_effort").to_ascii_lowercase();
        let effort = match &*effort {
            "" => None,
            // The ways people write them.
            "off" => Some("none"),
            "x-high" => Some("xhigh"),
            effort => Some(effort),
        };
        // Every model is asked to sum up its reasoning, as Codex does, until it refuses.
        let summary = provider.models.sums_up(model).then_some("concise");
        let reasoning = (effort.is_some() || summary.is_some())
            .then(|| known(json!({"effort": effort, "summary": summary})));
        // The reasoning comes back sealed, for the next request to bring along. The answer
        // to a compaction is sealed as a whole.
        let include = match reasoning {
            Some(_) if !compacts => json!(["reasoning.encrypted_content"]),
            _ => json!([]),
        };
        let format = asked.get("output_schema").map(|schema| {
            json!({"format": {"type": "json_schema", "name": "mag_output", "strict": true, "schema": schema}})
        });
        let body = known(json!({
            "model": model,
            "instructions": Some(instructions).filter(|text| !text.is_empty()),
            "input": input,
            "tools": tools,
            "tool_choice": "auto",
            "parallel_tool_calls": !compacts && provider.models.calls_in_parallel(model),
            "reasoning": reasoning,
            "store": false,
            "stream": true,
            "include": include,
            "service_tier": service_tier(asked)?,
            "prompt_cache_key": thread_id(&conversation),
            "text": format,
        }));
        let Value::Object(body) = body else {
            unreachable!()
        };
        Ok(Self {
            body,
            names,
            conversation,
        })
    }
}

/// The `provider_context` of an answer with these items.
pub(crate) fn context(provider: &Provider, model: &Value, items: &[Value]) -> Value {
    json!({
        "provider": provider.name,
        "format": "chatgpt.responses.output_items.v1",
        "model": model,
        "artifact": {"kind": "responses.output_items", "opaque": true, "items": items},
    })
}

/// What `options` say. The backend of ChatGPT calls the fast tier `priority`.
fn service_tier(asked: &Value) -> Result<Option<&'static str>, String> {
    match asked.get("options") {
        None => Ok(None),
        Some(options) if *options == json!({}) => Ok(None),
        Some(options) if *options == json!({"service_tier": "fast"}) => Ok(Some("priority")),
        Some(_) => Err("invalid `options`: only `service_tier` can be set, to `fast`".into()),
    }
}
