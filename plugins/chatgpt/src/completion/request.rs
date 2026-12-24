//! A `completion.request` as the request to the Responses API.

use serde_json::{json, Value};

use crate::conversation::Conversation;
use crate::dispatcher::{field, Provider};
use crate::models::reasoning_effort;
use crate::provider_tool_names::{request_tools, ProviderToolNames};
use crate::responses::request::{ResponseItem, ResponsesApiRequest, TextControls};

const PROVIDER_CONTEXT_FORMAT: &str = "chatgpt.responses.output_items.v1";

pub(super) struct Completion {
    /// The same for the requests of one conversation, so that the service can
    /// reuse what it has of it.
    pub(super) conversation: String,
    pub(super) request: ResponsesApiRequest,
    pub(super) tool_names: ProviderToolNames,
    /// The answer has to follow a schema. It makes sense only as a whole, so
    /// it does not stream.
    pub(super) structured: bool,
}

impl Completion {
    pub(super) async fn read(provider: &Provider, body: &Value) -> Result<Self, String> {
        let model = field(body, "model").ok_or("the request names no model")?;
        let conversation = field(body, "conversation")
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
        let effort = reasoning_effort(&body["reasoning_effort"])?;
        let schema = body.get("output_schema");

        let (instructions, input) = history(body, &provider.name, model)?;
        let (tool_names, tools) = request_tools(body)?;
        let mut request =
            ResponsesApiRequest::new(model, &conversation, instructions, input, tools);
        request.parallel_tool_calls = provider.models.calls_in_parallel(model).await;
        request.service_tier = service_tier(body)?;
        request.ask_reasoning(provider.models.reasoning(model, effort).await);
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

/// The conversation. `checkpoint` stands for what came before `messages`.
fn history(
    body: &Value,
    provider: &str,
    model: &str,
) -> Result<(String, Vec<ResponseItem>), String> {
    let mut conversation = Conversation::after(body.get("checkpoint"))?;
    for message in body["messages"]
        .as_array()
        .ok_or("`messages` must be an array")?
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

/// `options`: the only one is `service_tier = "fast"`, which the ChatGPT
/// backend calls `priority`.
pub(crate) fn service_tier(body: &Value) -> Result<Option<String>, String> {
    let Some(options) = body.get("options") else {
        return Ok(None);
    };
    let options = options.as_object().ok_or("`options` must be an object")?;
    match options.iter().next() {
        None => Ok(None),
        Some((option, tier))
            if options.len() == 1 && option == "service_tier" && tier == "fast" =>
        {
            Ok(Some("priority".into()))
        }
        Some(_) => Err("invalid `options`: only `service_tier` can be set, to `fast`".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_reads_a_checkpoint_and_only_what_came_after_it() {
        let body = json!({
            "checkpoint": [{ "type": "compaction", "encrypted_content": "sealed" }],
            "messages": [
                { "role": "system", "content": "base" },
                { "role": "user", "content": "go on" },
            ],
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

    #[test]
    fn the_only_provider_option_is_the_fast_tier() {
        let tier = |options: Value| service_tier(&json!({ "options": options }));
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
