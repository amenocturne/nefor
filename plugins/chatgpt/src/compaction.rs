//! One request to the service to replace a conversation by a short, sealed
//! item that stands for it.

use std::time::Instant;

use nefor_provider_toolkit::refusal::snippet;
use serde_json::{json, Value};

use crate::account;
use crate::completion::{refuses_reasoning, service_tier, StreamFailure};
use crate::conversation::Conversation;
use crate::dispatcher::{field, Events, Provider};
use crate::error::{ChatgptError, Stop};
use crate::provider_tool_names::{map_input_to_provider, request_tools};
use crate::responses::request::{ResponseItem, ResponsesApiRequest};
use crate::responses::{is_transient, AskedReasoning, ResponsesTurnContext, RETRIES};

pub(crate) async fn answer(events: Events, body: Value) -> Result<Value, Stop> {
    let signed_out = events.provider.signed_out.notified();
    let compaction = Compaction::read(&events.provider, &body).await?;
    tokio::select! {
        biased;
        _ = signed_out => Err(Stop::Failed(json!({
            "code": "compaction_interrupted", "message": "interrupted",
        }))),
        items = compaction.run(&events) => Ok(json!({ "checkpoint": items? })),
    }
}

struct Compaction {
    conversation: String,
    request: ResponsesApiRequest,
}

impl Compaction {
    async fn read(provider: &Provider, body: &Value) -> Result<Self, String> {
        let conversation_id =
            field(body, "conversation").ok_or("missing compaction conversation")?;
        let model = field(body, "model").ok_or("missing compaction model")?;
        let mut conversation = Conversation::after(body.get("checkpoint"))?;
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
        let (_, tools) = request_tools(body)?;
        map_input_to_provider(&mut input);
        input.push(ResponseItem::CompactionTrigger {});
        let mut request =
            ResponsesApiRequest::new(model, conversation_id, instructions, input, tools);
        request.service_tier = service_tier(body)?;
        request.ask_reasoning(provider.models.reasoning(model, None).await);
        // The answer is sealed as a whole; there is no reasoning to return.
        request.include.clear();
        Ok(Self {
            conversation: conversation_id.to_owned(),
            request,
        })
    }

    /// The checkpoint.
    async fn run(mut self, events: &Events) -> Result<Vec<ResponseItem>, Stop> {
        let provider = &events.provider;
        let auth = account::credentials_for(provider, "compact chat").await?;
        let mut turn = ResponsesTurnContext::for_conversation(&self.conversation);
        let started = Instant::now();
        let mut attempt = 0;
        loop {
            let error = match provider
                .client
                .compact_v2(&self.request, &auth, &mut turn)
                .await
            {
                Ok(items) => return Ok(items),
                Err(error) => error,
            };
            if self.request.reasoning.is_some() && refuses_reasoning(&error) {
                let model = &self.request.model;
                provider.models.refused_reasoning(model).await;
                self.request.ask_reasoning(AskedReasoning::Nothing);
                continue;
            }
            let delay = RETRIES
                .delay(attempt, None)
                .max(error.retry_after().unwrap_or_default());
            if !is_transient(&error) || !RETRIES.allows(started, delay) {
                return Err(match error {
                    ChatgptError::ResponsesEndpoint { status, body, .. } => {
                        format!("compact HTTP {status}: {}", snippet(&body))
                    }
                    error => format!("compact failed: {error}"),
                }
                .into());
            }
            attempt += 1;
            // Said each time, so that a wait of minutes is never a silent one.
            let retry = json!({
                "attempt": attempt,
                "delay_ms": delay.as_millis() as u64,
                "message": StreamFailure::from_error(error).diagnostic,
            });
            events.send("retry", retry).await?;
            tokio::time::sleep(delay).await;
        }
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
        let call = json!({ "id": "call_1", "name": "write_output", "arguments": {} });
        let body = json!({ "conversation": "c", "model": "m", "messages": [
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
            ("checkpoint", json!([]), "empty checkpoint"),
            ("checkpoint", json!([{ "type": "compaction" }]), "invalid"),
            ("checkpoint", json!({}), "invalid checkpoint"),
            ("messages", json!("x"), "messages must be an array"),
            ("messages", json!([]), "nothing to compact"),
            ("conversation", json!(" "), "conversation"),
            ("model", json!(null), "model"),
        ] {
            let mut body = json!({ "conversation": "c", "model": "m",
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
