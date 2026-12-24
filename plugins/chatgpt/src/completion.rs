//! One answer of a model.
//!
//! An attempt counts only once the service says the response is complete.
//! When the connection breaks before that, `retry` takes back what has
//! streamed, and the same request is sent again, for as long as it takes or
//! until someone cancels. A tool call is passed on only from a complete
//! response, so no tool ran for an attempt that was taken back.

mod attempt;
mod billing;
mod failure;
mod reasoning;
mod request;

use std::time::{Duration, Instant};

use nefor_provider_toolkit::refusal::snippet;
use rand::Rng;
use serde_json::{json, Value};

use crate::account;
use crate::dispatcher::Events;
use crate::error::{ChatgptError, Stop};
use crate::provider_tool_names::map_input_to_provider;
use crate::responses::{is_transient, AskedReasoning, ResponseStream, ResponsesTurnContext};

use attempt::{Answer, Attempt};
use billing::Billing;
pub(crate) use failure::StreamFailure;
pub(crate) use request::service_tier;
use request::Completion;

const RETRY_BASE_DELAY_MS: u64 = 200;
const RETRY_MAX_DELAY_MS: u64 = 30_000;

pub(crate) async fn answer(events: Events, body: Value) -> Result<Value, Stop> {
    let started = Instant::now();
    let provider = &events.provider;
    let completion = Completion::read(provider, &body).await?;
    let model = completion.request.model.clone();
    let mut billing = Billing::default();
    let answer = complete(&events, completion, &mut billing).await;
    if let Err(Stop::Unheard(_)) = answer {
        return answer.map(|_| Value::Null);
    }
    let mut about = json!({
        "model": model,
        "duration_ms": started.elapsed().as_millis() as u64,
    });
    if let Some(measured) = billing.latest.take() {
        about["latest_response_usage"] = measured;
    }
    if let Some(usage) = billing.total() {
        let usage = with(about.clone(), json!({ "usage": usage }));
        events.send("usage", usage).await?;
    }
    match answer {
        Err(Stop::Failed(failure)) => Err(Stop::Failed(with(about, failure))),
        Err(unheard) => Err(unheard),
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
            Ok(with(about, completed))
        }
    }
}

fn with(mut fields: Value, more: Value) -> Value {
    if let (Value::Object(fields), Value::Object(more)) = (&mut fields, more) {
        fields.extend(more);
    }
    fields
}

/// Sends the request until a response is complete, or cannot become so.
async fn complete(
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
    map_input_to_provider(&mut request.input);
    let mut turn = ResponsesTurnContext::for_conversation(&conversation);
    // Since the service last took the credentials.
    let mut refreshed = false;
    let mut attempts: u32 = 0;
    loop {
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
                return Err(match error {
                    ChatgptError::ResponsesEndpoint { status, body, .. } => {
                        format!("HTTP {status}: {}", snippet(&body))
                    }
                    error => format!("request failed: {error}"),
                }
                .into());
            }
        };
        if let Some(usage) = stream.usage() {
            provider.send("limits", account::limits_from(usage)).await?;
        }

        attempts += 1;
        let mut attempt = Attempt::new(events, !structured);
        let Some(failure) = attempt.read(&mut stream, billing).await? else {
            attempt.finish_reasoning().await?;
            billing.record(attempt.usage.take());
            return Ok(attempt.into_answer(&tool_names)?);
        };
        billing.record(attempt.usage.take());
        let mut said = failure.said(attempts);
        if !failure.retryable {
            attempt.finish_reasoning().await?;
            said["message"] = failure.message.into();
            return Err(Stop::Failed(said));
        }
        let delay = retry_delay(attempts).max(failure.retry_after.unwrap_or_default());
        said["message"] = failure.diagnostic.into();
        said["error"] = failure.message.into();
        said["delay_ms"] = (delay.as_millis() as u64).into();
        events.send("retry", said).await?;
        tokio::time::sleep(delay).await;
    }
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
