//! Asks the service, as Codex does.

use std::path::Path;
use std::time::Duration;

use nefor_provider_toolkit::http::reqwest_error_detail;
use nefor_provider_toolkit::refusal::{
    is_transient_status, refused_by_model, signals_terminal_quota_denial, snippet,
};
use reqwest::header::{ACCEPT, ACCEPT_ENCODING, RETRY_AFTER, USER_AGENT};
use reqwest::{Method, RequestBuilder, Response};
use serde_json::{json, Value};
use tokio::time::{timeout_at, Instant};

use crate::config::Config;
use crate::known;
use crate::login::Tokens;

pub(crate) struct Service {
    http: reqwest::Client,
    pub(crate) base_url: String,
    installation: String,
    pub(crate) headers_within: Duration,
    pub(crate) event_within: Duration,
    /// For the short requests: the models, the limits, the web.
    pub(crate) short_within: Duration,
    /// Between two attempts.
    pub(crate) longest_delay_ms: u64,
}

/// Why there is no answer.
#[derive(Default)]
pub(crate) struct Failure {
    /// For the person. Can quote the service.
    pub(crate) message: String,
    /// What happened, without a word of the service and without a URL: for the log.
    pub(crate) summary: Option<String>,
    pub(crate) category: Option<&'static str>,
    pub(crate) status: Option<u16>,
    pub(crate) body: String,
    /// The next attempt can go better.
    pub(crate) passing: bool,
    /// The service doesn't want to be asked again before.
    pub(crate) retry_after: Option<Duration>,
    /// More fields for whoever asked. Boxed, because a JSON value makes every `Result` large.
    pub(crate) more: Box<Value>,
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
    /// `detail` can quote the service.
    pub(crate) fn new(category: &'static str, summary: impl Into<String>, detail: &str) -> Self {
        let summary = summary.into();
        let message = match detail {
            "" => summary.clone(),
            detail => format!("{summary}: {detail}"),
        };
        Self {
            message,
            summary: Some(summary),
            category: Some(category),
            ..Self::default()
        }
    }

    /// One that the next attempt may not have.
    pub(crate) fn broken(category: &'static str, summary: impl Into<String>, detail: &str) -> Self {
        Self {
            passing: true,
            ..Self::new(category, summary, detail)
        }
    }

    /// No answer came, or not all of it.
    pub(crate) fn unreached(error: &reqwest::Error) -> Self {
        let summary = if error.is_timeout() {
            "timed out sending the request"
        } else if error.is_connect() {
            "could not connect to the service"
        } else {
            "could not send the request"
        };
        Self {
            // `is_connect` alone misses a failed DNS lookup, or a socket dropped while
            // writing. Any other error would come again.
            passing: error.is_connect() || error.is_timeout() || error.is_request(),
            ..Self::new("other", summary, &reqwest_error_detail(error))
        }
    }

    /// The text of an error may never end, so it has to be there within some time.
    pub(crate) async fn refused(response: Response, deadline: Instant) -> Self {
        let status = response.status();
        let code = status.as_u16();
        // A date is possible too, but this service sends seconds.
        let retry_after = response.headers().get(RETRY_AFTER);
        let retry_after = retry_after.and_then(|value| value.to_str().ok()?.trim().parse().ok());
        let body = match timeout_at(deadline, response.text()).await {
            Ok(Ok(body)) => body,
            Ok(Err(_)) => "<unreadable response body>".into(),
            Err(_) => "<response body timed out>".into(),
        };
        let failure = Self::new("endpoint", format!("HTTP {status}"), &snippet(&body));
        Self {
            status: Some(code),
            passing: is_transient_status(code) && !signals_terminal_quota_denial(code, &body),
            retry_after: retry_after.map(Duration::from_secs),
            body,
            ..failure
        }
    }

    /// What whoever asked is told.
    pub(crate) fn fields(self) -> Value {
        let code = self
            .status
            .and_then(|status| refused_by_model(status, &self.body));
        let mut fields = known(json!({
            "message": self.message, "code": code, "category": self.category, "failure_message": self.summary,
            "status": self.status,
        }));
        if let (Value::Object(fields), Value::Object(mut more)) = (&mut fields, *self.more) {
            fields.append(&mut more);
        }
        fields
    }
}

impl Service {
    pub(crate) fn new(
        http: reqwest::Client,
        config: &Config,
        folder: &Path,
    ) -> std::io::Result<Self> {
        Ok(Self {
            http,
            base_url: config.base_url.trim_end_matches('/').to_owned(),
            installation: installation(folder)?,
            headers_within: config.response_headers_timeout_ms,
            event_within: config.stream_idle_timeout_ms,
            short_within: config.short_request_timeout_ms,
            longest_delay_ms: config.max_delay_ms,
        })
    }

    pub(crate) fn request(
        &self,
        method: Method,
        url: String,
        login: &Tokens,
        accept: &str,
    ) -> RequestBuilder {
        let mut request = self
            .http
            .request(method, url)
            .bearer_auth(&login.access_token);
        if let Some(account) = &login.account_id {
            request = request.header("chatgpt-account-id", account);
        }
        request
            .header("originator", crate::oauth::ORIGINATOR)
            .header("x-codex-installation-id", &self.installation)
            .header(ACCEPT, accept)
            .header(ACCEPT_ENCODING, "identity")
            .header(
                USER_AGENT,
                concat!("nefor-chatgpt-provider/", env!("CARGO_PKG_VERSION")),
            )
    }

    pub(crate) async fn get(
        &self,
        url: String,
        login: &Tokens,
        accept: &str,
    ) -> Result<Value, Failure> {
        let request = self.request(Method::GET, url, login, accept);
        json(request, self.short_within).await
    }

    pub(crate) async fn post(
        &self,
        path: &str,
        login: &Tokens,
        body: &Value,
        limit: Duration,
    ) -> Result<Value, Failure> {
        let url = format!("{}/{path}", self.base_url);
        let request = self.request(Method::POST, url, login, "application/json");
        json(request.json(body), limit).await
    }
}

pub(crate) async fn json(request: RequestBuilder, limit: Duration) -> Result<Value, Failure> {
    let answer = send(request, limit).await?.bytes().await;
    let answer = answer.map_err(|error| Failure::unreached(&error))?;
    serde_json::from_slice(&answer)
        .map_err(|error| Failure::new("parse", "could not read the answer", &error.to_string()))
}

pub(crate) async fn send(request: RequestBuilder, limit: Duration) -> Result<Response, Failure> {
    let deadline = Instant::now() + limit;
    let response = request.timeout(limit).send().await;
    let response = response.map_err(|error| Failure::unreached(&error))?;
    if response.status().is_success() {
        return Ok(response);
    }
    Err(Failure::refused(response, deadline).await)
}

/// Codex tells the service which installation asks, by an ID that stays the same.
fn installation(folder: &Path) -> std::io::Result<String> {
    let file = folder.join("chatgpt-installation-id");
    let saved = std::fs::read_to_string(&file).unwrap_or_default();
    if !saved.trim().is_empty() {
        return Ok(saved.trim().to_owned());
    }
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::create_dir_all(folder)?;
    std::fs::write(file, &id)?;
    Ok(id)
}
