//! One answer of a model: from `completion.request` to the last
//! `completion.event`.
//!
//! An attempt counts only once the service says the response is complete.
//! When the connection breaks before that, what has streamed is taken back and
//! the same request is sent again, for as long as it takes or until someone
//! cancels. A tool call is passed on only from a complete response, so no tool
//! ran for an attempt that was taken back.

mod attempt;
mod billing;
mod failure;
mod reasoning;
mod request;

use std::sync::Arc;
use std::time::{Duration, Instant};

use rand::Rng;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::account;
use crate::dispatcher::{field, Provider, Sent};
use crate::error::{ChatgptError, Stop};
use crate::request_usage::estimate_serialized_tokens;
use crate::responses::{
    is_transient, snippet, AskedReasoning, ResponseStream, ResponsesTurnContext,
};

use attempt::{Answer, Attempt};
use billing::Billing;
pub(crate) use failure::StreamFailure;
pub(crate) use request::service_tier;
use request::Completion;

const RETRY_BASE_DELAY_MS: u64 = 200;
const RETRY_MAX_DELAY_MS: u64 = 30_000;

pub(crate) async fn start(provider: &Arc<Provider>, body: &Value) -> Sent {
    let Some(id) = field(body, "request_id") else {
        tracing::warn!("completion.request without a request_id; ignoring");
        return Ok(());
    };
    let events = Events {
        provider: provider.clone(),
        id: id.to_owned(),
    };
    let completion = match Completion::read(provider, body).await {
        Ok(completion) => completion,
        Err(error) => return events.send("failed", json!({ "error": error })).await,
    };
    let Some(cancelled) = provider.completions.open(id).await else {
        let error = format!("completion request `{id}` is already in flight");
        return events.send("failed", json!({ "error": error })).await;
    };
    provider.spawn(async move {
        tokio::select! {
            biased;
            _ = cancelled.cancelled() => Ok(()),
            sent = run(&events, completion, &cancelled) => sent,
        }
    });
    Ok(())
}

/// Where the events of one request go.
struct Events {
    provider: Arc<Provider>,
    id: String,
}

impl Events {
    async fn send(&self, event: &str, fields: Value) -> Sent {
        let mut body = json!({ "request_id": self.id, "event": event });
        if let (Value::Object(body), Value::Object(fields)) = (&mut body, fields) {
            body.extend(fields);
        }
        self.provider.send("completion.event", body).await
    }
}

async fn run(events: &Events, completion: Completion, cancelled: &CancellationToken) -> Sent {
    let started = Instant::now();
    let provider = &events.provider;
    let mut billing = Billing::default();
    let model = completion.request.model.clone();
    let answer = Stop::settle(answer(events, completion, &mut billing).await)?;
    if !provider.completions.close(&events.id, cancelled).await {
        return Ok(());
    }
    let duration_ms = started.elapsed().as_millis() as u64;
    if let Some(usage) = billing.total(&provider.name, &model, duration_ms) {
        events.send("usage", usage).await?;
    }
    let (event, mut last) = match answer {
        Err(message) => ("error", json!({ "message": message })),
        Ok(answer) => {
            for call in &answer.tool_calls {
                events.send("tool_call", call.clone()).await?;
            }
            let mut completed = json!({
                "text": answer.text,
                "reasoning": answer.reasoning,
                "finish_reason": answer.finish_reason,
            });
            if !answer.items.is_empty() {
                completed["provider_context"] =
                    request::provider_context(&provider.name, &model, &answer.items);
            }
            ("completed", completed)
        }
    };
    last["model"] = model.into();
    last["duration_ms"] = duration_ms.into();
    if let Some(measured) = billing.latest {
        last["latest_response_usage"] = measured;
    }
    events.send(event, last).await
}

/// Sends the request until a response is complete, or cannot become so.
async fn answer(
    events: &Events,
    completion: Completion,
    billing: &mut Billing,
) -> Result<Answer, Stop> {
    let provider = &events.provider;
    let Completion {
        conversation,
        mut request,
        tool_names,
        structured,
    } = completion;
    tool_names
        .map_input_to_provider(&mut request.input)
        .map_err(|error| error.to_string())?;
    let mut turn = ResponsesTurnContext::for_conversation(&conversation);
    // Since the service last took the credentials.
    let mut refreshed = false;
    let mut attempts: u32 = 0;
    loop {
        // An estimate, so that the context meter moves before the answer.
        events
            .send(
                "usage",
                json!({
                    "context_input_tokens": estimate_serialized_tokens(&request),
                    "context_input_accuracy": "estimated",
                }),
            )
            .await?;
        let auth = account::credentials_for(provider, "complete turn").await?;
        let mut stream = match provider.client.stream(&request, &auth, &mut turn).await {
            Ok(stream) => {
                refreshed = false;
                stream
            }
            // No connection, or a busy service: the same as a stream that broke.
            Err(error) if is_transient(&error) => ResponseStream::broken(error),
            Err(error) => {
                let send_again = match &error {
                    ChatgptError::ResponsesEndpoint { status: 401, .. } => {
                        account::recover(provider, &auth, &mut refreshed).await?
                    }
                    error if request.reasoning.is_some() && refuses_reasoning(error) => {
                        provider.models.refused_reasoning(&request.model).await;
                        request.ask_reasoning(AskedReasoning::Nothing);
                        true
                    }
                    _ => false,
                };
                if send_again {
                    billing.record(None);
                    continue;
                }
                return Err(Stop::Failed(match error {
                    ChatgptError::ResponsesEndpoint { status, body, .. } => {
                        format!("HTTP {status}: {}", snippet(&body))
                    }
                    error => format!("request failed: {error}"),
                }));
            }
        };
        if let Some(usage) = stream.usage() {
            let usage = serde_json::to_value(usage).unwrap_or_default();
            provider.send("usage.updated", usage).await?;
        }

        attempts += 1;
        let mut attempt = Attempt::new(events, &request.model, !structured);
        let failure = attempt.read(&mut stream, billing).await?;
        if let Some(failure) = &failure {
            let delay = retry_delay(attempts).max(failure.retry_after.unwrap_or_default());
            report_failure(events, attempts, failure, delay, attempt.began).await?;
            if failure.retryable {
                billing.record(attempt.usage);
                tokio::time::sleep(delay).await;
                continue;
            }
        }
        attempt.finish_reasoning().await?;
        billing.record(attempt.usage.take());
        if let Some(failure) = failure {
            return Err(Stop::Failed(failure.message));
        }
        return Ok(attempt.into_answer(&tool_names)?);
    }
}

/// `began` says that something of the attempt was seen: it has to be taken
/// back before the next one starts.
async fn report_failure(
    events: &Events,
    attempt: u32,
    failure: &StreamFailure,
    delay: Duration,
    began: bool,
) -> Sent {
    if failure.retryable && began {
        let discarded = json!({
            "attempt": attempt, "failure_kind": failure.kind, "message": failure.message,
        });
        events.send("attempt_discarded", discarded).await?;
    }
    let mut decision = json!({
        "attempt": attempt,
        "retry": failure.retryable,
        "retry_reason": if failure.retryable {
            "retryable_provisional_failure"
        } else {
            "failure_not_retryable"
        },
        "failure_kind": failure.kind,
        "delay_ms": if failure.retryable { delay.as_millis() as u64 } else { 0 },
        "error": failure.message,
        "failure_message": failure.diagnostic,
    });
    if let Some(status) = failure.status {
        decision["status"] = status.into();
    }
    events.send("retry_decision", decision).await
}

/// A random delay up to a ceiling that doubles, so that requests which failed
/// together do not come back together.
fn retry_delay(attempt: u32) -> Duration {
    let doubled = RETRY_BASE_DELAY_MS << attempt.saturating_sub(1).min(16);
    Duration::from_millis(rand::thread_rng().gen_range(0..=doubled.min(RETRY_MAX_DELAY_MS)))
}

/// The service words it as "Unsupported parameter: 'reasoning.summary' is not
/// supported with the '<model>' model."
pub(crate) fn refuses_reasoning(error: &ChatgptError) -> bool {
    let ChatgptError::ResponsesEndpoint {
        status: 400, body, ..
    } = error
    else {
        return false;
    };
    let body = body.to_ascii_lowercase();
    body.contains("unsupported parameter") && body.contains("reasoning.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_refused_reasoning_field_means_that_the_model_does_not_reason() {
        for (body, expected) in [
            (
                r#"{"error":{"message":"Unsupported parameter: 'reasoning.summary' is not supported with the 'gpt-5.3-codex-spark' model."}}"#,
                true,
            ),
            (
                r#"{"error":{"message":"Unsupported parameter: 'reasoning.effort' is not supported"}}"#,
                true,
            ),
            (
                r#"{"error":{"message":"No tool call found for function call output with call_id X"}}"#,
                false,
            ),
            // The effort has to be another one, so the person is told.
            (
                r#"{"error":{"message":"Unsupported value: 'none' is not supported with the 'gpt-5.5' model.","param":"reasoning.effort"}}"#,
                false,
            ),
            (
                r#"{"detail":"The 'gpt-5-codex' model is not supported with a ChatGPT account."}"#,
                false,
            ),
        ] {
            for (status, expected) in [(400, expected), (403, false)] {
                let error = ChatgptError::ResponsesEndpoint {
                    status,
                    body: body.into(),
                    retry_after: None,
                };
                assert_eq!(refuses_reasoning(&error), expected, "{status} {body}");
            }
        }
    }

    #[test]
    fn retry_delays_stay_under_their_ceiling() {
        for (attempt, ceiling) in [(1, 200), (2, 400), (5, 3_200), (99, 30_000)] {
            for _ in 0..50 {
                assert!(
                    retry_delay(attempt) <= Duration::from_millis(ceiling),
                    "{attempt}"
                );
            }
        }
    }
}
