//! One answer of a model.
//!
//! An answer is made of items: reasoning, messages and tool calls. When it breaks off before
//! the service says that it is complete, the finished items count and the half one doesn't,
//! as in Codex:
//!
//! - With a finished tool call, that was the answer. The tools run, and the model goes on from
//!   their results.
//! - Otherwise the service is asked again, until there is an answer or someone cancels. The
//!   finished items go with the request, so the model doesn't think the same twice.
//!
//! A tool call is passed on only at the end, so no tool has run for an attempt that broke off.

use std::time::Instant;

use serde_json::{json, Value};

use crate::billing::{self, Billing};
use crate::conversation::kept;
use crate::limits;
use crate::reasoning::Steps;
use crate::request::{self, Request};
use crate::response::{failed, open, Event, Response, Turn};
use crate::retry::{delay_of_answer, told};
use crate::service::Failure;
use crate::{Events, Provider};

pub(crate) async fn reply(
    provider: &Provider,
    asked: &Value,
    events: &Events,
) -> Result<Value, Failure> {
    let started = Instant::now();
    let request = Request::read(provider, asked)?;
    let model = request.body["model"].clone();
    let mut billing = Billing::default();
    let result = answer(provider, request, events, &mut billing).await;

    let duration_ms = started.elapsed().as_millis() as u64;
    let about = json!({"model": model, "duration_ms": duration_ms, "latest_response_usage": billing.latest});
    if let Some(usage) = billing.total() {
        let used = with(about.clone(), json!({"usage": usage}));
        events.send("usage", used).await;
    }
    let answer = result.map_err(|failure| Failure {
        more: with(about.clone(), *failure.more).into(),
        ..failure
    })?;
    for call in answer.items.iter().filter(|item| is_call(item)) {
        let arguments = call["arguments"].as_str().unwrap_or_default();
        let arguments: Value = serde_json::from_str(arguments).unwrap_or_else(|_| arguments.into());
        let wanted = json!({"id": call["call_id"], "name": call["name"], "arguments": arguments});
        events.send("tool_call", wanted).await;
    }
    let context =
        (!answer.items.is_empty()).then(|| request::context(provider, &model, &answer.items));
    let completed = json!({
        "text": answer.said.text, "reasoning": answer.said.reasoning, "finish_reason": answer.finish_reason,
        "provider_context": context,
    });
    Ok(with(about, completed))
}

fn with(mut fields: Value, more: Value) -> Value {
    if let (Value::Object(fields), Value::Object(more)) = (&mut fields, more) {
        fields.extend(more);
    }
    fields
}

fn is_call(item: &Value) -> bool {
    item["type"] == "function_call"
}

async fn answer(
    provider: &Provider,
    mut request: Request,
    events: &Events,
    billing: &mut Billing,
) -> Result<Answer, Failure> {
    // An answer that follows a schema makes sense only as a whole.
    let structured = request.body.contains_key("text");
    let mut turn = Turn::new(&request.conversation);
    let mut attempt = 0;
    let mut answer = Answer::default();
    loop {
        let result = match open(provider, &mut request.body, &mut turn).await {
            Ok(mut response) => {
                if let Some(limits) = limits::of_headers(response.response.headers()) {
                    provider.events.send("limits", limits).await;
                }
                let result = answer.read(&mut response, events, structured).await;
                billing.add(answer.usage.take(), answer.measured.take());
                result
            }
            Err(failure) => {
                // Nobody knows what the service did before it broke off.
                if failure.passing {
                    billing.add(None, None);
                }
                Err(failure)
            }
        };
        attempt += 1;
        let failure = match result {
            Ok(()) => {
                answer.end_reasoning(events).await;
                answer.finish(&request)?;
                return Ok(answer);
            }
            Err(failure) => failure,
        };
        if !failure.passing {
            answer.end_reasoning(events).await;
            return Err(Failure {
                more: json!({"attempt": attempt}).into(),
                ..failure
            });
        }
        let finished = answer.keep_finished();
        if finished.iter().any(is_call) {
            tracing::warn!(
                reason = failure.summary,
                "going on with the finished tool calls"
            );
            answer.finish(&request)?;
            return Ok(answer);
        }
        if structured {
            answer = Answer::default();
        } else if let Some(Value::Array(input)) = request.body.get_mut("input") {
            input.extend(finished);
        }
        let delay = delay_of_answer(attempt, &failure, provider.service.longest_delay_ms);
        events.send("retry", told(attempt, delay, &failure)).await;
        answer.say_again(events).await;
        tokio::time::sleep(delay).await;
    }
}

/// What the model has said, in the attempts so far.
#[derive(Default)]
struct Answer {
    said: Said,
    /// What of it belongs to finished items.
    finished: Said,
    /// What the model finished in this attempt, with its place.
    places: Vec<(Option<u64>, Value)>,
    /// The same in order, after what it finished in the attempts before.
    items: Vec<Value>,
    finish_reason: Option<String>,
    usage: Option<Value>,
    measured: Option<Value>,
}

#[derive(Clone, Default)]
struct Said {
    text: String,
    reasoning: String,
    steps: Steps,
}

impl Answer {
    async fn read(
        &mut self,
        response: &mut Response,
        events: &Events,
        structured: bool,
    ) -> Result<(), Failure> {
        loop {
            match response.next().await? {
                Event::Text { delta } => {
                    self.said.text.push_str(&delta);
                    if !structured {
                        events.send("text_delta", json!({"text": delta})).await;
                    }
                }
                Event::ReasoningSummary { delta } => {
                    let steps = self.said.steps.push(&delta);
                    self.reason(steps, events).await;
                }
                Event::Reasoning { delta } => {
                    self.end_reasoning(events).await;
                    self.reason(vec![delta], events).await;
                }
                Event::Item { item, output_index } => {
                    self.end_reasoning(events).await;
                    self.finished = self.said.clone();
                    self.places.push((output_index, kept(item)));
                }
                Event::Completed { response } => {
                    self.usage = billing::component(&response);
                    self.measured = billing::measured(&response);
                    return Ok(());
                }
                Event::Incomplete { response } => {
                    self.usage = billing::component(&response);
                    let reason = response["incomplete_details"]["reason"].as_str();
                    self.finish_reason = Some(reason.unwrap_or("incomplete").to_owned());
                    return Ok(());
                }
                Event::Failed { response } => {
                    self.usage = billing::component(&response);
                    return Err(failed(&response));
                }
                Event::Other => {}
            }
        }
    }

    async fn reason(&mut self, parts: Vec<String>, events: &Events) {
        for text in parts {
            self.said.reasoning.push_str(&text);
            events.send("reasoning_delta", json!({"text": text})).await;
        }
    }

    /// What the model was still in the middle of saying.
    async fn end_reasoning(&mut self, events: &Events) {
        let rest = self.said.steps.finish();
        self.reason(rest, events).await;
    }

    /// The attempt broke off. Returns the items it had finished.
    fn keep_finished(&mut self) -> Vec<Value> {
        self.said = self.finished.clone();
        let before = self.items.len();
        self.put_in_order();
        self.items[before..].to_vec()
    }

    /// After a `retry`, which takes back everything.
    async fn say_again(&self, events: &Events) {
        let Said {
            text, reasoning, ..
        } = &self.said;
        if !reasoning.is_empty() {
            events
                .send("reasoning_delta", json!({"text": reasoning}))
                .await;
        }
        if !text.is_empty() {
            events.send("text_delta", json!({"text": text})).await;
        }
    }

    /// They come in the order they were finished. One without a place goes last.
    fn put_in_order(&mut self) {
        self.places
            .sort_by_key(|(place, _)| place.unwrap_or(u64::MAX));
        self.items
            .extend(self.places.drain(..).map(|(_, item)| item));
    }

    fn finish(&mut self, request: &Request) -> Result<(), String> {
        self.put_in_order();
        for item in &mut self.items {
            for part in item["content"].as_array().into_iter().flatten() {
                if let Some(refusal) = part["refusal"].as_str() {
                    return Err(format!("the model refused: {refusal}"));
                }
            }
            if is_call(item) {
                let called = item["name"].as_str().unwrap_or_default();
                let Some(name) = request.names.get(called) else {
                    return Err(format!(
                        "the model called `{called}`, which it was not given"
                    ));
                };
                item["name"] = name.as_str().into();
            }
        }
        let calls = self.items.iter().any(is_call);
        let reason = if calls { "tool_calls" } else { "stop" };
        self.finish_reason.get_or_insert_with(|| reason.to_owned());
        Ok(())
    }
}
