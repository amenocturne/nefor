//! What a model says of its thinking. A person sees it as text. The service wants it back in
//! the form it had, with the answer it belongs to, and only a service that knows it.

use std::time::Instant;

use serde_json::{json, Map, Value};

use crate::config::Config;
use crate::Events;

#[derive(Default)]
pub(crate) struct Reasoning {
    pub(crate) text: String,
    /// The field that the text came in, for services without `reasoning_details`.
    field: Option<&'static str>,
    /// The `reasoning_details` of OpenRouter: text, signatures, encrypted blocks.
    details: Vec<Value>,
    since: Option<Instant>,
    ended: bool,
}

impl Reasoning {
    pub(crate) async fn read(&mut self, delta: &Value, events: &Events) {
        // vLLM and DeepSeek name it `reasoning_content`; Ollama, Groq and OpenRouter `reasoning`.
        // Who sends both says the same in both.
        for field in ["reasoning_content", "reasoning"] {
            let Some(text) = delta[field].as_str().filter(|text| !text.is_empty()) else {
                continue;
            };
            if self.field != Some("reasoning_content") {
                self.field = Some(field);
            }
            self.since.get_or_insert_with(Instant::now);
            self.text.push_str(text);
            events.send("reasoning_delta", json!({"text": text})).await;
            break;
        }
        for piece in delta["reasoning_details"].as_array().into_iter().flatten() {
            let last = self.details.last_mut();
            if !last.is_some_and(|last| join(last, piece)) {
                self.details.push(piece.clone());
            }
        }
    }

    /// The model has begun to answer, or has finished without that.
    pub(crate) async fn end(&mut self, events: &Events) {
        let Some(since) = self.since.filter(|_| !self.ended) else {
            return;
        };
        self.ended = true;
        let duration_ms = since.elapsed().as_millis() as u64;
        let ended = json!({"text": self.text, "duration_ms": duration_ms});
        events.send("reasoning_end", ended).await;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty() && self.details.is_empty()
    }

    /// The `provider_context` that lua/openai/init.lua keeps with the answer.
    pub(crate) fn context(&self, config: &Config, model: &Value) -> Option<Value> {
        let artifact = if self.details.is_empty() {
            json!({self.field?: self.text})
        } else {
            json!({"reasoning_details": self.details})
        };
        let mut context = origin(config, model);
        context["artifact"] = artifact;
        Some(context)
    }
}

/// What a `provider_context` must say for its reasoning to go back.
fn origin(config: &Config, model: &Value) -> Value {
    json!({"provider": config.name, "base_url": config.base_url, "model": model,
        "format": "openai-chat-reasoning-v1"})
}

/// The fields to send with a message, if this service and model had put them there.
pub(crate) fn to_give_back<'a>(
    message: &'a Value,
    config: &Config,
    model: &str,
) -> Option<&'a Map<String, Value>> {
    let context = message["provider_context"].as_object()?;
    let origin = origin(config, &model.into());
    let mut origin = origin.as_object()?.iter();
    let ours = origin.all(|(name, value)| context.get(name) == Some(value));
    context.get("artifact")?.as_object().filter(|_| ours)
}

/// Streaming cuts one block of text into many pieces, which have to go back as one: only the
/// last piece brings the signature. False when `piece` begins another block.
fn join(block: &mut Value, piece: &Value) -> bool {
    let field = match block["type"].as_str() {
        Some("reasoning.text") => "text",
        Some("reasoning.summary") => "summary",
        _ => return false,
    };
    let (Some(block), Some(piece)) = (block.as_object_mut(), piece.as_object()) else {
        return false;
    };
    let unknown = |value: &Value| value.is_null() || value == "";
    let differs = |(name, value): (&String, &Value)| {
        let known = block.get(name).filter(|known| !unknown(known));
        name != field && !unknown(value) && known.is_some_and(|known| known != value)
    };
    if piece.get("type") != block.get("type") || piece.iter().any(differs) {
        return false;
    }
    for (name, value) in piece {
        match block.get_mut(name) {
            Some(Value::String(text)) if name == field => {
                text.push_str(value.as_str().unwrap_or_default());
            }
            Some(known) if !unknown(known) => {}
            _ => drop(block.insert(name.clone(), value.clone())),
        }
    }
    true
}
