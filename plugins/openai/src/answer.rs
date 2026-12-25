//! What the service has streamed of an answer.

use std::collections::BTreeMap;

use nefor_provider_toolkit::refusal::is_transient_error;
use serde_json::{json, Map, Value};

use crate::reasoning::Reasoning;
use crate::service::Failure;
use crate::Events;

#[derive(Default)]
pub(crate) struct Answer {
    /// Whether the text is JSON for a program. A person doesn't watch that arrive.
    pub(crate) structured: bool,
    pub(crate) id: Option<String>,
    pub(crate) text: String,
    pub(crate) reasoning: Reasoning,
    /// By their index in the stream.
    pub(crate) tool_calls: BTreeMap<u64, ToolCall>,
    pub(crate) finish_reason: Option<String>,
    pub(crate) usage: Option<Value>,
}

#[derive(Default)]
pub(crate) struct ToolCall {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) arguments: String,
}

impl Answer {
    /// Takes the data of one event.
    pub(crate) async fn read(&mut self, data: &str, events: &Events) -> Result<(), Failure> {
        let data = data.trim();
        if data.is_empty() {
            return Ok(());
        }
        if data == "[DONE]" {
            // The service means it, and would end the next answer in the same way.
            let unfinished = self.finish_reason.is_none() && !self.is_empty();
            let problem = "the service ended the answer without a finish_reason";
            return if unfinished {
                Err(problem.to_owned().into())
            } else {
                Ok(())
            };
        }
        let malformed = |problem: String| format!("malformed streamed response: {problem}");
        let chunk: Value =
            serde_json::from_str(data).map_err(|error| malformed(error.to_string()))?;
        if let Some(error) = chunk["error"].as_object() {
            if is_transient_error(&chunk["error"]) {
                return Err(Failure::broken_off("the service reported an error"));
            }
            let message = error.get("message").and_then(Value::as_str);
            let message = message.unwrap_or("provider returned an error");
            return Err(format!("provider stream error: {message}").into());
        }
        if self.id.is_none() {
            self.id = text(&chunk["id"]).map(str::to_owned);
        }
        let choice = &chunk["choices"][0];
        let delta = &choice["delta"];
        if let Some(text) = text(&delta["content"]) {
            self.say(text, events).await;
        }
        if let Some(reason) = text(&delta["refusal"]) {
            return Err(format!("provider refused the request: {reason}").into());
        }
        self.reasoning.read(delta, events).await;
        for piece in delta["tool_calls"].as_array().into_iter().flatten() {
            let index = piece["index"].as_u64();
            let index = index
                .ok_or_else(|| malformed("tool-call chunk is missing required index".into()))?;
            let call = self.tool_calls.entry(index).or_default();
            let function = &piece["function"];
            if let Some(id) = text(&piece["id"]) {
                call.id = id.into();
            }
            if let Some(name) = text(&function["name"]) {
                call.name = name.into();
            }
            call.arguments += text(&function["arguments"]).unwrap_or_default();
        }
        match choice["finish_reason"].as_str() {
            None => {}
            Some(reason @ ("stop" | "length" | "tool_calls" | "content_filter")) => {
                self.finish_reason = Some(reason.into());
                self.reasoning.end(events).await;
            }
            // OpenRouter, when the service behind it broke off.
            Some("error") => return Err(Failure::broken_off("the service gave up the answer")),
            Some(other) => return Err(malformed(format!("unknown finish_reason {other:?}")).into()),
        }
        if let Some(usage) = chunk["usage"].as_object() {
            self.usage = Some(sorted_usage(usage));
        }
        Ok(())
    }

    async fn say(&mut self, mut text: &str, events: &Events) {
        self.reasoning.end(events).await;
        // Ollama can leave the closing tag of the reasoning in front of the answer.
        if self.text.is_empty() && !self.reasoning.text.is_empty() {
            if let Some(rest) = text.trim_start().strip_prefix("</think>") {
                text = rest.trim_start_matches(|c: char| c == '>' || c.is_whitespace());
            }
        }
        self.text += text;
        if !text.is_empty() && !self.structured {
            events.send("text_delta", json!({"text": text})).await;
        }
    }

    /// Whether the service has said nothing yet.
    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.reasoning.is_empty() && self.tool_calls.is_empty()
    }

    /// What a finished answer lacks.
    pub(crate) fn problem(&self) -> Option<String> {
        let incomplete = |call: &ToolCall| call.id.is_empty() || call.name.is_empty();
        let (index, _) = self.tool_calls.iter().find(|(_, call)| incomplete(call))?;
        Some(format!("incomplete streamed tool call at index {index}"))
    }
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

/// The token counts that every service has, and what only this one says (the price, for
/// example) in `extensions`.
fn sorted_usage(usage: &Map<String, Value>) -> Value {
    let (mut counts, mut extensions) = (Map::new(), Map::new());
    for (name, value) in usage {
        let common =
            ["prompt_tokens", "completion_tokens", "total_tokens"].contains(&name.as_str());
        let group = if common { &mut counts } else { &mut extensions };
        group.insert(name.clone(), value.clone());
    }
    if !extensions.is_empty() {
        counts.insert("extensions".into(), extensions.into());
    }
    counts.into()
}
