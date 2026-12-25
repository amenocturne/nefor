//! One answer of a model while it streams.

use std::collections::VecDeque;

use nefor_provider_toolkit::http::reqwest_error_detail;
use nefor_provider_toolkit::refusal::is_transient_error;
use nefor_provider_toolkit::sse::{SseBuffer, SseError, SseFrame};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::time::{timeout_at, Instant};

use crate::login::Tokens;
use crate::service::{Failure, Service};
use crate::Provider;

/// The attempts to get one answer.
pub(crate) struct Turn {
    session: String,
    thread: String,
    /// What the first answer said about the machine that has the conversation. The next
    /// attempts go to the same one.
    state: Option<String>,
    /// The login was renewed, and no answer has come since.
    renewed: bool,
}

impl Turn {
    pub(crate) fn new(conversation: &str) -> Self {
        Self {
            session: session_id(conversation),
            thread: thread_id(conversation),
            state: None,
            renewed: false,
        }
    }
}

/// The service groups the requests of a conversation by two IDs. It wants UUIDs, so they are
/// made from ours, the same ones each time.
pub(crate) fn session_id(conversation: &str) -> String {
    uuid("nefor.chatgpt-provider.session.v1", conversation)
}

/// Also the key of the service's cache for the conversation.
pub(crate) fn thread_id(conversation: &str) -> String {
    uuid("nefor.chatgpt-provider.thread.v1", conversation)
}

fn uuid(space: &str, id: &str) -> String {
    let digest = Sha256::digest([space, id].join("\0"));
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    let uuid = uuid::Builder::from_custom_bytes(bytes).into_uuid();
    uuid.to_string()
}

/// Asks once, and again when the service refuses the login or a summary of the reasoning.
pub(crate) async fn open(
    provider: &Provider,
    body: &mut Map<String, Value>,
    turn: &mut Turn,
) -> Result<Response, Failure> {
    loop {
        let login = provider.account.login().await?;
        let failure = match send(&provider.service, &login, body, turn).await {
            Ok(response) => {
                turn.renewed = false;
                return Ok(response);
            }
            Err(failure) => failure,
        };
        if failure.status == Some(401) {
            let token = &login.access_token;
            if provider.account.refused(token, &mut turn.renewed).await? {
                continue;
            }
        } else if refuses_summary(&failure) && remove_summary(body) {
            provider.models.refuses_summary(&body["model"]);
            continue;
        }
        return Err(failure);
    }
}

/// The service words it as "Unsupported parameter: 'reasoning.summary' is not supported with
/// the '<model>' model."
fn refuses_summary(failure: &Failure) -> bool {
    let body = failure.body.to_ascii_lowercase();
    failure.status == Some(400)
        && body.contains("unsupported parameter")
        && body.contains("reasoning.summary")
}

/// The effort stays: the person has chosen it. False if there was no summary to remove.
fn remove_summary(body: &mut Map<String, Value>) -> bool {
    let Some(reasoning) = body.get_mut("reasoning").and_then(Value::as_object_mut) else {
        return false;
    };
    let was_asked = reasoning.shift_remove("summary").is_some();
    if reasoning.is_empty() {
        body.shift_remove("reasoning");
        body["include"] = json!([]);
    }
    was_asked
}

async fn send(
    service: &Service,
    login: &Tokens,
    body: &Map<String, Value>,
    turn: &mut Turn,
) -> Result<Response, Failure> {
    let url = format!("{}/responses", service.base_url);
    let mut request = service
        .request(Method::POST, url, login, "text/event-stream")
        .header("session-id", &turn.session)
        .header("thread-id", &turn.thread);
    if let Some(state) = &turn.state {
        request = request.header(TURN_STATE, state);
    }
    tracing::info!(model = %body["model"], "asking");
    tracing::debug!(body = %json!(body), "asking");

    let deadline = Instant::now() + service.headers_within;
    let response = timeout_at(deadline, request.json(body).send()).await;
    let response = response
        .map_err(|_| {
            let limit = service.headers_within.as_millis();
            let summary = format!("no response headers after {limit}ms");
            Failure::broken("headers_timeout", summary, "")
        })?
        .map_err(|error| Failure::unreached(&error))?;
    if !response.status().is_success() {
        return Err(Failure::refused(response, deadline).await);
    }
    if turn.state.is_none() {
        let state = response.headers().get(TURN_STATE);
        turn.state = state.and_then(|state| state.to_str().ok().map(str::to_owned));
    }
    Ok(Response {
        event_within: service.event_within,
        response,
        buffer: SseBuffer::new(),
        frames: VecDeque::new(),
    })
}

const TURN_STATE: &str = "x-codex-turn-state";

pub(crate) struct Response {
    pub(crate) response: reqwest::Response,
    event_within: std::time::Duration,
    buffer: SseBuffer,
    frames: VecDeque<Result<SseFrame, SseError>>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
pub(crate) enum Event {
    #[serde(rename = "response.output_text.delta")]
    Text { delta: String },
    #[serde(rename = "response.reasoning_summary_text.delta")]
    ReasoningSummary { delta: String },
    #[serde(rename = "response.reasoning_text.delta")]
    Reasoning { delta: String },
    #[serde(rename = "response.output_item.done")]
    Item {
        item: Value,
        output_index: Option<u64>,
    },
    #[serde(rename = "response.completed")]
    Completed { response: Value },
    #[serde(rename = "response.incomplete")]
    Incomplete { response: Value },
    #[serde(rename = "response.failed")]
    Failed { response: Value },
    #[serde(other)]
    Other,
}

impl Response {
    pub(crate) async fn next(&mut self) -> Result<Event, Failure> {
        let unreadable =
            |error: String| Failure::new("parse", "could not parse the answer", &error);
        let mut deadline = Instant::now() + self.event_within;
        loop {
            while let Some(frame) = self.frames.pop_front() {
                let data = frame.map_err(|error| unreadable(error.to_string()))?.data;
                tracing::debug!(data, "event");
                match serde_json::from_str(&data) {
                    Ok(Event::Other) => {}
                    Ok(event) => return Ok(event),
                    Err(error) => return Err(unreadable(error.to_string())),
                }
            }
            let (category, summary, detail) =
                match timeout_at(deadline, self.response.chunk()).await {
                    Ok(Ok(Some(bytes))) => {
                        self.buffer.push(&bytes);
                        self.frames.extend(self.buffer.drain());
                        // Comments don't count: a proxy can keep sending them after what is
                        // behind it has gone silent.
                        if !self.frames.is_empty() {
                            deadline = Instant::now() + self.event_within;
                        }
                        continue;
                    }
                    Ok(Ok(None)) => (
                        "clean_eof",
                        "the answer ended before it was complete".into(),
                        String::new(),
                    ),
                    Ok(Err(error)) => (
                        "body_read",
                        "could not read the answer".into(),
                        reqwest_error_detail(&error),
                    ),
                    Err(_) => (
                        "idle_timeout",
                        format!("no event for {}ms", self.event_within.as_millis()),
                        String::new(),
                    ),
                };
            return Err(Failure::broken(category, summary, &detail));
        }
    }
}

/// The service ended the answer with an error of its own.
pub(crate) fn failed(response: &Value) -> Failure {
    let error = &response["error"];
    let message = error["message"].as_str().unwrap_or("response.failed");
    Failure {
        message: message.into(),
        passing: is_transient_error(error),
        ..Failure::new("semantic", "the service reported response.failed", "")
    }
}
