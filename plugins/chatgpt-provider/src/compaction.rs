//! One request to the service to replace a conversation by a short, sealed
//! item that stands for it.

use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};

use crate::account;
use crate::completion::{refuses_reasoning, service_tier, StreamFailure};
use crate::conversation::Conversation;
use crate::dispatcher::{field, Provider, Sent};
use crate::error::{ChatgptError, Stop};
use crate::provider_tool_names::{map_input_to_provider, request_tools};
use crate::responses::request::{ResponseItem, ResponsesApiRequest};
use crate::responses::{
    budget_allows, is_transient, retry_delay, snippet, AskedReasoning, ResponsesTurnContext,
};

pub(crate) async fn start(provider: &Arc<Provider>, body: &Value) -> Sent {
    let Some(id) = field(body, "request_id").map(str::to_owned) else {
        tracing::warn!("compaction.request without a request_id; ignoring");
        return Ok(());
    };
    let compaction = match Compaction::read(provider, body).await {
        Ok(compaction) => compaction,
        Err(error) => return finish(provider, &id, Err(error)).await,
    };
    let Some(cancelled) = provider.compactions.open(&id).await else {
        return Ok(());
    };
    let provider = provider.clone();
    provider.clone().spawn(async move {
        let result = tokio::select! {
            biased;
            _ = cancelled.cancelled() => return Ok(()),
            result = compaction.run(&provider, &id) => Stop::settle(result)?,
        };
        if provider.compactions.close(&id, &cancelled).await {
            finish(&provider, &id, result).await?;
        }
        Ok(())
    });
    Ok(())
}

async fn finish(provider: &Provider, id: &str, result: Result<Value, String>) -> Sent {
    let mut body = json!({ "request_id": id });
    match result {
        Ok(Value::Object(compacted)) => {
            if let Value::Object(body) = &mut body {
                body.extend(compacted);
            }
        }
        Ok(_) => {}
        Err(message) => {
            body["error"] = json!({ "code": "provider_compaction_failed", "message": message });
        }
    }
    provider.send("compaction.result", body).await
}

struct Compaction {
    conversation: String,
    request: ResponsesApiRequest,
}

impl Compaction {
    async fn read(provider: &Provider, body: &Value) -> Result<Self, String> {
        let id = field(body, "conversation_id").ok_or("missing compaction conversation_id")?;
        let model = field(body, "model").ok_or("missing compaction model")?;
        let mut conversation = Conversation::default();
        if let Some(earlier) = body.get("model_context_artifact") {
            // Without it, only the end of the conversation would be compacted.
            let items: Vec<ResponseItem> = serde_json::from_value(earlier["items"].clone())
                .map_err(|error| format!("invalid compaction items: {error}"))?;
            if items.is_empty() {
                return Err("empty compaction items".into());
            }
            conversation.push_items(items);
        }
        let messages = body["messages"]
            .as_array()
            .ok_or("compaction messages must be an array")?;
        for message in messages {
            conversation.push_message(message)?;
        }
        let (instructions, mut input) = conversation.finish();
        if instructions.is_empty() && input.is_empty() {
            return Err("nothing to compact".into());
        }
        let tools = provider.tools.all().await;
        let (_, tools) = request_tools(&tools).map_err(|error| error.to_string())?;
        map_input_to_provider(&mut input);
        input.push(ResponseItem::CompactionTrigger {});
        let mut request = ResponsesApiRequest::new(model, id, instructions, input, tools);
        request.service_tier = service_tier(body)?;
        request.ask_reasoning(provider.models.reasoning(model, None).await);
        // The answer is sealed as a whole; there is no reasoning to return.
        request.include.clear();
        Ok(Self {
            conversation: id.to_owned(),
            request,
        })
    }

    async fn run(mut self, provider: &Provider, id: &str) -> Result<Value, Stop> {
        let auth = account::credentials_for(provider, "compact chat").await?;
        let mut turn = ResponsesTurnContext::for_conversation(&self.conversation);
        let started = Instant::now();
        let mut attempt = 0;
        let items = loop {
            let error = match provider
                .client
                .compact_v2(&self.request, &auth, &mut turn)
                .await
            {
                Ok(items) => break items,
                Err(error) => error,
            };
            if self.request.reasoning.is_some() && refuses_reasoning(&error) {
                let model = &self.request.model;
                provider.models.refused_reasoning(model).await;
                self.request.ask_reasoning(AskedReasoning::Nothing);
                continue;
            }
            let delay = retry_delay(attempt, None).max(error.retry_after().unwrap_or_default());
            if !is_transient(&error) || !budget_allows(started, delay) {
                return Err(Stop::Failed(match error {
                    ChatgptError::ResponsesEndpoint { status, body, .. } => {
                        format!("compact HTTP {status}: {}", snippet(&body))
                    }
                    error => format!("compact failed: {error}"),
                }));
            }
            attempt += 1;
            // Said each time, so that a wait of minutes is never a silent one.
            let retry = json!({
                "request_id": id,
                "attempt": attempt,
                "delay_ms": delay.as_millis() as u64,
                "message": StreamFailure::from_error(error).diagnostic,
            });
            provider.send("compaction.retry", retry).await?;
            tokio::time::sleep(delay).await;
        };
        Ok(json!({
            "model": self.request.model,
            "model_context_artifact": {
                "kind": "responses.compaction", "opaque": true, "encrypted": true,
                "item_count": items.len(), "items": items,
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_past_call_of_a_tool_that_no_process_offers_is_compacted() {
        let (out, _lines) = tokio::sync::mpsc::channel(1);
        let provider = crate::dispatcher::tests::provider(out).await;
        // An agent with a typed answer calls `write_output`, which only its own
        // requests list.
        let call = json!({ "id": "call_1", "type": "function",
            "function": { "name": "write_output", "arguments": "{}" } });
        let body = json!({ "conversation_id": "c", "model": "m", "messages": [
            { "role": "user", "content": "Answer" },
            { "role": "assistant", "content": "", "tool_calls": [call] },
            { "role": "tool", "tool_call_id": "call_1", "content": "saved" },
        ] });
        let compaction = Compaction::read(&provider, &body).await.expect("request");
        let sent = compaction.request.input.iter().any(|item| {
            matches!(item, ResponseItem::FunctionCall { name, .. } if name == "write_output")
        });
        assert!(sent);
    }

    #[tokio::test]
    async fn a_checkpoint_that_cannot_be_read_is_an_error() {
        let (out, _lines) = tokio::sync::mpsc::channel(1);
        let provider = crate::dispatcher::tests::provider(out).await;
        for (field, value, expected) in [
            (
                "model_context_artifact",
                json!({ "items": [] }),
                "empty compaction items",
            ),
            (
                "model_context_artifact",
                json!({ "items": [{ "type": "compaction" }] }),
                "invalid",
            ),
            (
                "model_context_artifact",
                json!({}),
                "invalid compaction items",
            ),
            ("messages", json!("x"), "messages must be an array"),
            ("messages", json!([]), "nothing to compact"),
            ("conversation_id", json!(" "), "conversation_id"),
            ("model", json!(null), "model"),
        ] {
            let mut body = json!({ "conversation_id": "c", "model": "m",
                "messages": [{ "role": "user", "content": "tail" }] });
            body[field] = value.clone();
            let error = Compaction::read(&provider, &body).await.err();
            assert!(
                error.is_some_and(|error| error.contains(expected)),
                "{field} = {value}"
            );
        }
    }
}
