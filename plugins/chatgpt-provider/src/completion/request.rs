//! A `completion.request` as the request to the Responses API.

use serde_json::{json, Value};

use crate::catalog::{ToolCatalog, ToolSpec};
use crate::conversation::Conversation;
use crate::dispatcher::{field, Provider};
use crate::models::reasoning_effort;
use crate::provider_tool_names::{request_tools, ProviderToolNames};
use crate::responses::request::{ResponseItem, ResponsesApiRequest, TextControls};

const PROVIDER_CONTEXT_FORMAT: &str = "chatgpt.responses.output_items.v1";

pub(super) struct Completion {
    /// Stays the same between requests of one conversation, so that the
    /// service can reuse what it has of it.
    pub(super) conversation: String,
    pub(super) request: ResponsesApiRequest,
    pub(super) tool_names: ProviderToolNames,
    /// The answer has to follow a schema. It makes sense only as a whole, so
    /// it does not stream.
    pub(super) structured: bool,
}

impl Completion {
    pub(super) async fn read(provider: &Provider, body: &Value) -> Result<Self, String> {
        let model = match field(body, "model") {
            Some(model) => model.to_owned(),
            None => provider.models.selected().await.ok_or(
                "no model configured: supply a model in the request or set the provider default",
            )?,
        };
        let id = field(body, "request_id").unwrap_or_default();
        let conversation = field(body, "conversation_id").unwrap_or(id).to_owned();
        let effort = reasoning_effort(&body["reasoning_effort"])?;
        let schema = body.get("output_schema");

        let (instructions, input) = history(body, &provider.name, &model)?;
        let tools = requested_tools(&provider.tools, body).await?;
        let (tool_names, tools) = request_tools(&tools).map_err(|error| error.to_string())?;
        let mut request =
            ResponsesApiRequest::new(&model, &conversation, instructions, input, tools);
        request.parallel_tool_calls = provider.models.calls_in_parallel(&model).await;
        request.service_tier = service_tier(body)?;
        request.set_reasoning(provider.models.reasons(&model).await.then_some(effort));
        request.text = schema.map(|schema| TextControls {
            verbosity: None,
            format: Some(json!({
                "type": "json_schema", "name": "mag_output", "strict": true, "schema": schema,
            })),
        });
        Ok(Self {
            conversation,
            request,
            tool_names,
            structured: schema.is_some(),
        })
    }
}

/// The conversation: all its messages, or a checkpoint and what came after it.
fn history(
    body: &Value,
    provider: &str,
    model: &str,
) -> Result<(String, Vec<ResponseItem>), String> {
    let mut conversation = Conversation::default();
    if let Some(system) = field(body, "system") {
        conversation.instruct(system);
    }
    let messages = match body.get("conversation_context") {
        Some(context) => {
            let items = context["compaction"]["checkpoint"]["artifact"]["items"].clone();
            let items = serde_json::from_value(items)
                .map_err(|error| format!("invalid checkpoint items: {error}"))?;
            conversation.push_items(items);
            &context["tail_messages"]
        }
        None => &body["messages"],
    };
    for message in messages
        .as_array()
        .ok_or("completion.request `messages` must be an array")?
    {
        match returned_items(message, provider, model)? {
            Some(items) => conversation.push_items(items),
            None => conversation.push_message(message)?,
        }
    }
    Ok(conversation.finish())
}

/// What this model returned with the message, for the service to read as it
/// wrote it. Another model cannot read it, and gets the text.
fn returned_items(
    message: &Value,
    provider: &str,
    model: &str,
) -> Result<Option<Vec<ResponseItem>>, String> {
    let context = &message["provider_context"];
    let same_model = context.get("model").is_none_or(|made_by| made_by == model);
    if context["provider"] != provider
        || context["format"] != PROVIDER_CONTEXT_FORMAT
        || !same_model
    {
        return Ok(None);
    }
    serde_json::from_value(context["artifact"]["items"].clone())
        .map(Some)
        .map_err(|error| format!("compatible provider_context has invalid items: {error}"))
}

pub(super) fn provider_context(provider: &str, model: &str, items: &[ResponseItem]) -> Value {
    json!({
        "provider": provider,
        "format": PROVIDER_CONTEXT_FORMAT,
        "model": model,
        "artifact": { "kind": "responses.output_items", "opaque": true, "items": items },
    })
}

/// The tools `tools` names, in that order. A request can bring a definition of
/// its own in `tool_specs`, for one that is registered or one only it has. A
/// name nobody defines is left out.
async fn requested_tools(catalog: &ToolCatalog, body: &Value) -> Result<Vec<ToolSpec>, String> {
    let wrong = "completion.request `tools` must be false or a list of different tool names";
    let mut names: Vec<String> = Vec::new();
    let requested = match body.get("tools") {
        None | Some(Value::Bool(false)) => return Ok(Vec::new()),
        Some(tools) => tools.as_array().ok_or(wrong)?,
    };
    for name in requested {
        let name = name
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or(wrong)?;
        if names.iter().any(|known| known == name) {
            return Err(wrong.into());
        }
        names.push(name.to_owned());
    }
    let own = ToolCatalog::parse_tools(body.get("tool_specs").unwrap_or(&Value::Null));
    let registered = catalog.project_names(&names).await;
    let tools = names.iter().filter_map(|name| {
        let registered = registered.iter().find(|tool| &tool.name == name);
        // The provider that registered such a tool runs it itself.
        if registered.is_some_and(|tool| !tool.execution.is_routed()) {
            return None;
        }
        let tool = own
            .iter()
            .find(|tool| &tool.name == name && tool.execution.is_routed());
        if tool.or(registered).is_none() {
            tracing::warn!(tool = %name, "a request names a tool nobody defines");
        }
        tool.or(registered).cloned()
    });
    Ok(tools.collect())
}

/// `provider_options`: the only one is `service_tier = "fast"`, which the
/// ChatGPT backend calls `priority`.
pub(crate) fn service_tier(body: &Value) -> Result<Option<String>, String> {
    let Some(options) = body.get("provider_options") else {
        return Ok(None);
    };
    let options = options
        .as_object()
        .ok_or("`provider_options` must be an object")?;
    match options.iter().next() {
        None => Ok(None),
        Some((option, tier))
            if options.len() == 1 && option == "service_tier" && tier == "fast" =>
        {
            Ok(Some("priority".into()))
        }
        Some(_) => {
            Err("invalid `provider_options`: only `service_tier` can be set, to `fast`".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_reads_a_checkpoint_and_only_what_came_after_it() {
        let body = json!({
            "system": "base",
            "conversation_context": {
                "compaction": { "checkpoint": { "artifact": { "items": [
                    { "type": "compaction", "encrypted_content": "sealed" },
                ] } } },
                "tail_messages": [{ "role": "user", "content": "go on" }],
            },
        });
        let (instructions, input) = history(&body, "chatgpt", "m").unwrap();
        assert_eq!(instructions, "base");
        assert_eq!(
            json!(input),
            json!([
                { "type": "compaction", "encrypted_content": "sealed" },
                { "type": "message", "role": "user",
                    "content": [{ "type": "input_text", "text": "go on" }] },
            ])
        );
    }

    #[test]
    fn only_the_model_that_returned_items_gets_them_back() {
        let sealed = json!([{ "type": "reasoning", "encrypted_content": "sealed", "summary": [] }]);
        let items: Vec<ResponseItem> = serde_json::from_value(sealed.clone()).unwrap();
        let mut message = json!({ "role": "assistant", "content": "seen",
            "provider_context": provider_context("chatgpt", "m", &items) });
        assert_eq!(
            returned_items(&message, "chatgpt", "m").unwrap(),
            Some(items)
        );
        assert_eq!(returned_items(&message, "chatgpt", "other").unwrap(), None);
        assert_eq!(returned_items(&message, "other", "m").unwrap(), None);
        message["provider_context"]["artifact"]["items"] = json!([{ "type": "unknown" }]);
        assert!(returned_items(&message, "chatgpt", "m")
            .unwrap_err()
            .contains("invalid items"));
    }

    #[tokio::test]
    async fn a_request_gets_the_tools_it_names_in_its_order() {
        let catalog = ToolCatalog::new();
        let native = json!({ "kind": "provider_native", "provider": "chatgpt" });
        let registered = json!([
            { "name": "read", "description": "registered" },
            { "name": "write", "description": "registered" },
            { "name": "search", "description": "registered", "execution": native },
        ]);
        catalog
            .register_from("tool-gate", ToolCatalog::parse_tools(&registered))
            .await;
        for (tools, specs, expected) in [
            (Value::Null, Value::Null, Err(())),
            (json!(false), Value::Null, Ok(vec![])),
            (json!([]), Value::Null, Ok(vec![])),
            (
                json!(["write", "gone", "search", "read"]),
                json!([{ "name": "read", "description": "own" }, { "name": "unnamed" }]),
                Ok(vec![("write", "registered"), ("read", "own")]),
            ),
            (
                json!(["submit", "forged"]),
                json!([{ "name": "submit", "description": "own" },
                    { "name": "forged", "execution": native }]),
                Ok(vec![("submit", "own")]),
            ),
            (json!(true), Value::Null, Err(())),
            (json!("read"), Value::Null, Err(())),
            (json!(["read", 7]), Value::Null, Err(())),
            (json!([" "]), Value::Null, Err(())),
            (json!(["read", "read"]), Value::Null, Err(())),
        ] {
            let body = json!({ "tools": tools, "tool_specs": specs });
            let found = requested_tools(&catalog, &body).await;
            let found = found.as_ref().map(|tools| {
                tools
                    .iter()
                    .map(|tool| (tool.name.as_str(), tool.description.as_str()))
                    .collect()
            });
            assert_eq!(found.map_err(|_| ()), expected, "{body}");
        }
        assert!(requested_tools(&catalog, &json!({}))
            .await
            .unwrap()
            .is_empty());
    }

    #[test]
    fn the_only_provider_option_is_the_fast_tier() {
        let tier = |options: Value| service_tier(&json!({ "provider_options": options }));
        assert_eq!(service_tier(&json!({})), Ok(None));
        assert_eq!(tier(json!({})), Ok(None));
        assert_eq!(
            tier(json!({ "service_tier": "fast" })),
            Ok(Some("priority".into()))
        );
        for wrong in [
            Value::Null,
            json!([]),
            json!({ "service_tier": null }),
            json!({ "service_tier": "standard" }),
            json!({ "service_tier": "fast", "unknown": true }),
        ] {
            assert!(tier(wrong.clone()).is_err(), "{wrong}");
        }
    }
}
