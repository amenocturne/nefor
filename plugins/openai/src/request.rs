//! The body of a request to the service, from the `completion.request` of lua/openai/init.lua.

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::config::Config;
use crate::reasoning;

#[derive(Deserialize)]
struct Request {
    model: Option<String>,
    messages: Vec<Value>,
    #[serde(default)]
    tools: Vec<Value>,
    reasoning_effort: Option<String>,
    output_schema: Option<Value>,
    #[serde(default)]
    request_additions: Map<String, Value>,
}

pub(crate) fn body(
    request: Map<String, Value>,
    config: &Config,
) -> Result<Map<String, Value>, String> {
    let request: Request =
        serde_json::from_value(request.into()).map_err(|error| error.to_string())?;
    let model = request.model.ok_or("no model configured")?;

    let mut body = Map::new();
    let messages = request.messages.iter();
    let messages = messages.map(|message| native_message(message, config, &model));
    let messages = messages.collect();
    body.insert("model".into(), model.into());
    body.insert("messages".into(), messages);
    body.insert("stream".into(), true.into());
    // Many services refuse the field for a model that can't think, whatever it says.
    let effort = request.reasoning_effort.filter(|effort| effort != "none");
    if let Some(effort) = effort {
        body.insert("reasoning_effort".into(), effort.into());
    }
    // Without it OpenAI says nothing about the tokens of a streamed answer.
    body.insert("stream_options".into(), json!({"include_usage": true}));
    if !request.tools.is_empty() {
        let tools = request.tools.iter();
        let tools = tools.map(|tool| json!({"type": "function", "function": tool}));
        body.insert("tools".into(), tools.collect());
    }
    if let Some(schema) = request.output_schema {
        let schema = json!({"name": "mag_output", "strict": true, "schema": schema});
        let format = json!({"type": "json_schema", "json_schema": schema});
        body.insert("response_format".into(), format);
    }
    for (name, value) in request.request_additions {
        if body.contains_key(&name) {
            return Err(format!(
                "the addition `{name}` is a field that the request has already"
            ));
        }
        body.insert(name, value);
    }
    Ok(body)
}

fn native_message(message: &Value, config: &Config, model: &str) -> Value {
    let mut native = Map::new();
    native.insert("role".into(), message["role"].clone());
    match &message["content"] {
        // Beside tool calls Ollama refuses the content `null`.
        Value::Null => {}
        Value::String(text) if message["role"] == "assistant" && text.trim().is_empty() => {}
        Value::String(text) => drop(native.insert("content".into(), text.as_str().into())),
        // An image, for example. Here only text can be sent.
        other => drop(native.insert("content".into(), other.to_string().into())),
    }
    if let Some(calls) = message["tool_calls"].as_array() {
        let calls = calls.iter().map(|call| {
            let function = &call["function"];
            json!({"id": call["id"], "type": "function",
                "function": {"name": function["name"], "arguments": function["arguments"]}})
        });
        native.insert("tool_calls".into(), calls.collect());
    }
    if let Some(reasoning) = reasoning::to_give_back(message, config, model) {
        native.extend(reasoning.clone());
    }
    if let Some(id) = message.get("tool_call_id") {
        native.insert("tool_call_id".into(), id.clone());
    }
    native.into()
}
