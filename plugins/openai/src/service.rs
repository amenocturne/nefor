//! Asks the service, and reads the stream of its answer.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use nefor_provider_toolkit::http::{reqwest_error_detail, ProviderHttpError};
use nefor_provider_toolkit::refusal::{
    is_transient_status, signals_terminal_quota_denial, snippet,
};
use nefor_provider_toolkit::sse::SseBuffer;
use reqwest::header::{HeaderMap, ACCEPT, ACCEPT_ENCODING, CONTENT_TYPE, RETRY_AFTER};
use serde_json::{json, Map, Value};
use tokio::time::{timeout_at, Instant};

use crate::answer::Answer;
use crate::config::Config;
use crate::request;
use crate::retry::{Attempts, Broken};
use crate::Events;

#[derive(Clone)]
pub(crate) struct Service {
    pub(crate) http: reqwest::Client,
    pub(crate) config: Arc<Config>,
    pub(crate) key: Option<String>,
    /// Models that have refused a request because of its tools.
    without_tools: Arc<Mutex<HashSet<String>>>,
}

/// Why there is no answer.
#[derive(Default)]
pub(crate) struct Failure {
    /// Can quote the service, unless something is `broken`.
    pub(crate) message: String,
    /// Set if the next attempt can go better.
    pub(crate) broken: Option<Broken>,
    pub(crate) status: Option<u16>,
    /// The service doesn't want to be asked again before.
    pub(crate) not_before: Option<Instant>,
    /// How often it was tried, if that was the limit.
    pub(crate) retry: Option<Value>,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            message,
            ..Self::default()
        }
    }
}

impl Failure {
    /// The answer broke off. `message` doesn't quote the service.
    pub(crate) fn broken_off(message: impl Into<String>) -> Self {
        Self {
            broken: Some(Broken::Stream),
            ..Self::from(message.into())
        }
    }
}

impl Service {
    pub(crate) fn new(config: Config) -> Result<Self, ProviderHttpError> {
        Ok(Self {
            http: nefor_provider_toolkit::http::client()?,
            config: Arc::new(config),
            key: None,
            without_tools: Arc::default(),
        })
    }

    pub(crate) fn with_key(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let header = &self.config.auth_header;
        match &self.key {
            None => request,
            Some(key) if header.eq_ignore_ascii_case("Authorization") => request.bearer_auth(key),
            Some(key) => request.header(header, key),
        }
    }

    /// Fills the `answer`, and says so in `events` while it does. Dropping it closes the
    /// connection.
    pub(crate) async fn ask(
        &self,
        request: Map<String, Value>,
        answer: &mut Answer,
        events: &Events,
    ) -> Result<(), Failure> {
        let mut body = request::body(request, &self.config)?;
        let model = body["model"].to_string();
        let without_tools = || {
            self.without_tools
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        if without_tools().contains(&model) {
            body.shift_remove("tools");
        }
        let result = self.ask_until_answered(&body, answer, events).await;
        // Ollama, about a model that can't call any. The person has asked for an answer, and
        // can have one without tools.
        let refused = matches!(&result, Err(failure) if failure.status == Some(400)
            && failure.message.to_ascii_lowercase().contains("does not support tools"));
        if !refused || body.shift_remove("tools").is_none() {
            return result;
        }
        without_tools().insert(model);
        self.ask_until_answered(&body, answer, events).await
    }

    async fn ask_until_answered(
        &self,
        body: &Map<String, Value>,
        answer: &mut Answer,
        events: &Events,
    ) -> Result<(), Failure> {
        let mut attempts = Attempts::new(&self.config.retry_policy);
        loop {
            // This protocol doesn't say which parts of an answer are finished before all of it
            // is. So the next attempt starts from nothing.
            *answer = Answer {
                structured: body.contains_key("response_format"),
                ..Answer::default()
            };
            match self.ask_once(body, answer, events).await {
                Ok(()) => return Ok(()),
                Err(failure) => attempts.wait_after(failure, events).await?,
            }
        }
    }

    async fn ask_once(
        &self,
        body: &Map<String, Value>,
        answer: &mut Answer,
        events: &Events,
    ) -> Result<(), Failure> {
        let request = self
            .http
            .post(format!("{}/v1/chat/completions", self.config.base_url));
        let request = request
            .header(ACCEPT, "text/event-stream")
            .header(ACCEPT_ENCODING, "identity");
        let request = self.with_key(request.json(body));
        tracing::info!(model = %body["model"], "asking");
        tracing::debug!(body = %json!(body), "asking");

        let limit_ms = self.config.retry_policy.response_headers_timeout_ms;
        let deadline = Instant::now() + Duration::from_millis(limit_ms);
        let unreached = |message| Failure {
            broken: Some(Broken::Transport),
            ..Failure::from(message)
        };
        let response = timeout_at(deadline, request.send()).await;
        let response = response
            .map_err(|_| {
                unreached(format!(
                    "timed out waiting for response headers after {limit_ms}ms"
                ))
            })?
            .map_err(|error| unreached(reqwest_error_detail(&error.without_url())))?;

        let status = response.status();
        let content_type = response.headers().get(CONTENT_TYPE).cloned();
        let content_type = content_type
            .as_ref()
            .and_then(|value| value.to_str().ok())
            .unwrap_or("<missing>");
        let media_type = content_type.split(';').next().unwrap_or_default().trim();
        if status.is_success() && media_type.eq_ignore_ascii_case("text/event-stream") {
            let read = self.read(response, answer, events).await;
            return read.map_err(|failure| Failure {
                status: Some(status.as_u16()),
                ..failure
            });
        }

        let not_before =
            retry_after(response.headers()).and_then(|wait| Instant::now().checked_add(wait));
        // The text of an error may never end, so it has to be there within the same time.
        let text = match timeout_at(deadline, response.bytes()).await {
            Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
            Ok(Err(_)) => "<unreadable response body>".into(),
            Err(_) => "<response body timed out>".into(),
        };
        tracing::debug!(%status, %text, "refused");
        if status.is_success() {
            let text = snippet(&text);
            return Err(format!("malformed streamed response: expected streaming SSE response with Content-Type text/event-stream, got {content_type:?}: {text}").into());
        }
        let code = status.as_u16();
        let broken = match code {
            _ if !is_transient_status(code) || signals_terminal_quota_denial(code, &text) => None,
            429 => Some(Broken::RateLimit),
            _ => Some(Broken::Server),
        };
        // What the service says stays out of the log, where the message of a retry ends up.
        let message = if broken.is_some() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {code}: {text}")
        };
        Err(Failure {
            message,
            broken,
            status: Some(code),
            not_before,
            retry: None,
        })
    }

    async fn read(
        &self,
        response: reqwest::Response,
        answer: &mut Answer,
        events: &Events,
    ) -> Result<(), Failure> {
        let policy = &self.config.retry_policy;
        let idle = Duration::from_millis(policy.stream_idle_timeout_ms);
        let patience = Duration::from_millis(policy.stream_event_timeout_ms);
        let mut bytes = response.bytes_stream();
        let mut buffer = SseBuffer::new();
        let mut event_by = Instant::now() + patience;
        let ended = loop {
            let data_by = Instant::now() + idle;
            match timeout_at(data_by.min(event_by), bytes.next()).await {
                Ok(Some(Ok(bytes))) => buffer.push(&bytes),
                Ok(Some(Err(error))) => break reqwest_error_detail(&error.without_url()),
                Ok(None) => break "the answer ended before it was complete".into(),
                Err(_) if event_by < data_by => {
                    break format!("only keep-alives for {}ms", patience.as_millis())
                }
                Err(_) => break format!("no data for {}ms", idle.as_millis()),
            }
            for frame in buffer.drain() {
                let frame = frame.map_err(|error| error.to_string())?;
                tracing::debug!(data = frame.data, "event");
                answer.read(&frame.data, events).await?;
                event_by = Instant::now() + patience;
            }
        };
        // With a reason, the answer is whole, however the connection ended.
        if answer.finish_reason.is_none() {
            return Err(Failure::broken_off(ended));
        }
        answer
            .problem()
            .map_or(Ok(()), |problem| Err(problem.into()))
    }
}

/// `Retry-After` is a number of seconds or a date.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(
        date.duration_since(std::time::SystemTime::now())
            .unwrap_or_default(),
    )
}
