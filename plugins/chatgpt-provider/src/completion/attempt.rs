//! One response while it streams.

use futures::StreamExt;
use serde_json::{json, Map, Value};

use super::billing::{self, Billing};
use super::failure::StreamFailure;
use super::reasoning::Steps;
use super::Events;
use crate::dispatcher::Sent;
use crate::error::ChatgptError;
use crate::provider_tool_names::ProviderToolNames;
use crate::responses::{ResponseEvent, ResponseItem, ResponseStream};
use crate::transport::TransportError;

pub(super) struct Attempt<'a> {
    events: &'a Events,
    model: &'a str,
    streams_text: bool,
    /// Something of the response arrived.
    pub(super) began: bool,
    pub(super) usage: Option<Map<String, Value>>,
    text: String,
    reasoning: String,
    steps: Steps,
    /// What the model produced, each with its place in the response.
    items: Vec<(Option<u32>, ResponseItem)>,
    finish_reason: Option<String>,
}

pub(super) struct Answer {
    pub(super) text: String,
    pub(super) reasoning: String,
    pub(super) tool_calls: Vec<Value>,
    pub(super) items: Vec<ResponseItem>,
    pub(super) finish_reason: String,
}

impl<'a> Attempt<'a> {
    pub(super) fn new(events: &'a Events, model: &'a str, streams_text: bool) -> Self {
        Self {
            events,
            model,
            streams_text,
            began: false,
            usage: None,
            text: String::new(),
            reasoning: String::new(),
            steps: Steps::default(),
            items: Vec::new(),
            finish_reason: None,
        }
    }

    /// Reads until the response ends. `Some` says that it did not end well.
    pub(super) async fn read(
        &mut self,
        stream: &mut ResponseStream,
        billing: &mut Billing,
    ) -> Result<Option<StreamFailure>, TransportError> {
        loop {
            let next = stream.next().await;
            let event = match next.unwrap_or(Err(ChatgptError::ResponsesStreamEnded)) {
                Ok(event) => event,
                Err(error) => {
                    let failure = StreamFailure::from_error(error);
                    return Ok(Some(failure.with_status(stream.status())));
                }
            };
            match event {
                ResponseEvent::Created { .. } | ResponseEvent::Other => continue,
                ResponseEvent::Completed { response } => {
                    self.completed(&response, billing).await?;
                    return Ok(None);
                }
                ResponseEvent::Incomplete { response } => {
                    self.usage = billing::component(&response);
                    let reason = response["incomplete_details"]["reason"].as_str();
                    self.finish_reason = Some(reason.unwrap_or("incomplete").to_owned());
                    return Ok(None);
                }
                ResponseEvent::Failed { response } => {
                    self.usage = billing::component(&response);
                    let failure = StreamFailure::reported(&response);
                    return Ok(Some(failure.with_status(stream.status())));
                }
                ResponseEvent::OutputTextDelta { delta, .. } => {
                    self.text.push_str(&delta);
                    if self.streams_text {
                        self.events
                            .send("text_delta", json!({ "text": delta }))
                            .await?;
                    }
                }
                ResponseEvent::ReasoningSummaryDelta { delta, .. } => {
                    let steps = self.steps.push(&delta);
                    self.reason(steps).await?;
                }
                ResponseEvent::ReasoningContentDelta { delta, .. } => {
                    self.finish_reasoning().await?;
                    self.reason(vec![delta]).await?;
                }
                ResponseEvent::OutputItemDone { item, output_index } => {
                    self.items.push((output_index, item));
                }
                // The complete item follows, with everything these say.
                ResponseEvent::ReasoningSummaryPartAdded { .. }
                | ResponseEvent::OutputItemAdded { .. }
                | ResponseEvent::FunctionCallArgumentsDelta { .. }
                | ResponseEvent::FunctionCallArgumentsDone { .. } => {}
            }
            self.began = true;
        }
    }

    async fn completed(&mut self, response: &Value, billing: &mut Billing) -> Sent {
        self.usage = billing::component(response);
        self.finish_reason = response["finish_reason"].as_str().map(str::to_owned);
        let source = json!({ "provider": self.events.provider.name, "model": self.model });
        if let Some(measured) = billing::measured(response) {
            let mut usage = source.clone();
            usage["latest_response_usage"] = measured.clone();
            self.events.send("usage", usage).await?;
            billing.latest = Some(measured);
        }
        let mut completed = source;
        if let Some(id) = response["id"].as_str() {
            completed["response_id"] = id.into();
        }
        self.events.send("response_completed", completed).await
    }

    /// What the model was still in the middle of saying.
    pub(super) async fn finish_reasoning(&mut self) -> Sent {
        let steps = self.steps.finish();
        self.reason(steps).await
    }

    async fn reason(&mut self, parts: Vec<String>) -> Sent {
        for text in parts {
            self.reasoning.push_str(&text);
            self.events
                .send("reasoning_delta", json!({ "text": text }))
                .await?;
        }
        Ok(())
    }

    pub(super) fn into_answer(mut self, names: &ProviderToolNames) -> Result<Answer, String> {
        // Items arrive in the order they were finished. One without a place
        // follows those that have one.
        self.items
            .sort_by_key(|(place, _)| place.unwrap_or(u32::MAX));
        for pair in self.items.windows(2) {
            if let (Some(place), true) = (pair[0].0, pair[0].0 == pair[1].0) {
                return Err(format!(
                    "Responses stream completed more than one output item at index {place}"
                ));
            }
        }
        let mut items: Vec<_> = self.items.into_iter().map(|(_, item)| item).collect();
        names
            .map_output_to_internal(&mut items)
            .map_err(|error| error.to_string())?;
        let tool_calls: Vec<_> = items.iter().filter_map(tool_call).collect();
        let finish_reason = self.finish_reason.unwrap_or_else(|| {
            if tool_calls.is_empty() {
                "stop"
            } else {
                "tool_calls"
            }
            .to_owned()
        });
        Ok(Answer {
            text: self.text,
            reasoning: self.reasoning,
            tool_calls,
            items,
            finish_reason,
        })
    }
}

fn tool_call(item: &ResponseItem) -> Option<Value> {
    let ResponseItem::FunctionCall {
        call_id,
        name,
        arguments,
        ..
    } = item
    else {
        return None;
    };
    let arguments: Value =
        serde_json::from_str(arguments).unwrap_or_else(|_| arguments.as_str().into());
    Some(json!({ "id": call_id, "name": name, "arguments": arguments }))
}
