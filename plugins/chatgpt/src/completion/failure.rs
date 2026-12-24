//! Why an attempt failed, and whether the same request can still succeed.

use std::time::Duration;

use nefor_provider_toolkit::refusal::snippet;
use serde_json::{json, Value};

use crate::error::ChatgptError;
use crate::responses::is_transient;

#[derive(Debug)]
pub(crate) struct StreamFailure {
    pub(super) kind: &'static str,
    /// For the person, with what the service said.
    pub(super) message: String,
    /// For the log: nothing the service wrote, and no URL.
    pub(crate) diagnostic: String,
    pub(super) status: Option<u16>,
    pub(super) retryable: bool,
    pub(super) retry_after: Option<Duration>,
}

impl StreamFailure {
    pub(crate) fn from_error(error: ChatgptError) -> Self {
        let retryable = is_transient(&error);
        let retry_after = error.retry_after();
        let mut status = None;
        let (kind, diagnostic) = match &error {
            ChatgptError::ResponsesEndpoint { status: code, .. } => {
                status = Some(*code);
                let name = reqwest::StatusCode::from_u16(*code)
                    .map_or_else(|_| code.to_string(), |code| code.to_string());
                ("endpoint", format!("HTTP {name}"))
            }
            ChatgptError::Http(error) => {
                let problem = if error.is_timeout() {
                    "timed out sending Responses request"
                } else if error.is_connect() {
                    "could not connect to Responses endpoint"
                } else {
                    "could not send Responses request"
                };
                status = error.status().map(|status| status.as_u16());
                ("other", problem.into())
            }
            ChatgptError::ResponsesStreamRead(_) => {
                ("body_read", "could not read response stream".into())
            }
            ChatgptError::ResponsesStreamParse(_) => {
                ("parse", "could not parse response stream".into())
            }
            ChatgptError::ResponsesHeadersTimeout { .. } => ("headers_timeout", error.to_string()),
            ChatgptError::ResponsesStreamIdleTimeout { .. } => ("idle_timeout", error.to_string()),
            ChatgptError::ResponsesStreamEnded => ("clean_eof", error.to_string()),
            _ => ("other", "Responses stream failed".into()),
        };
        let message = match &error {
            ChatgptError::ResponsesEndpoint { body, .. } if body.is_empty() => diagnostic.clone(),
            ChatgptError::ResponsesEndpoint { body, .. } => {
                format!("{diagnostic}: {}", snippet(body))
            }
            ChatgptError::Http(error) => format!("{diagnostic}: {error}"),
            error => format!("stream error: {error}"),
        };
        Self {
            kind,
            message,
            diagnostic,
            status,
            retryable,
            retry_after,
        }
    }

    /// The service ended the response with an error of its own.
    pub(super) fn reported(response: &Value) -> Self {
        let error = response.get("error").unwrap_or(response);
        let field = |name| error[name].as_str().unwrap_or_default();
        let said =
            format!("{} {} {}", field("code"), field("type"), field("message")).to_lowercase();
        let passing = [
            "overload",
            "server_error",
            "service_unavailable",
            "temporarily unavailable",
            "server busy",
            "try again later",
            "an error occurred while processing your request",
        ];
        Self {
            kind: "semantic",
            message: response["error"]["message"]
                .as_str()
                .unwrap_or("response.failed")
                .to_owned(),
            diagnostic: "provider reported response.failed".into(),
            status: None,
            retryable: passing.iter().any(|sign| said.contains(sign)),
            retry_after: None,
        }
    }

    /// The fields that `retry` and `failed` share.
    pub(super) fn said(&self, attempt: u32) -> Value {
        let mut said = json!({
            "attempt": attempt,
            "category": self.kind,
            "failure_message": self.diagnostic,
        });
        if let Some(status) = self.status {
            said["status"] = status.into();
        }
        said
    }

    pub(super) fn with_status(mut self, status: Option<u16>) -> Self {
        self.status = self.status.or(status);
        self
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_broken_connection_or_a_busy_service_is_worth_another_attempt() {
        let endpoint = |status, body: &str| ChatgptError::ResponsesEndpoint {
            status,
            body: body.into(),
            retry_after: None,
        };
        for (error, kind, retryable, message, diagnostic) in [
            (
                endpoint(503, "what the service wrote"),
                "endpoint",
                true,
                "HTTP 503 Service Unavailable: what the service wrote",
                "HTTP 503 Service Unavailable",
            ),
            (
                endpoint(429, ""),
                "endpoint",
                true,
                "HTTP 429 Too Many Requests",
                "HTTP 429 Too Many Requests",
            ),
            (
                endpoint(429, "insufficient_quota"),
                "endpoint",
                false,
                "HTTP 429 Too Many Requests: insufficient_quota",
                "HTTP 429 Too Many Requests",
            ),
            (
                ChatgptError::ResponsesStreamRead("reset".into()),
                "body_read",
                true,
                "stream error: responses SSE stream read error: reset",
                "could not read response stream",
            ),
            (
                ChatgptError::ResponsesStreamParse("bad".into()),
                "parse",
                false,
                "stream error: responses SSE stream parse error: bad",
                "could not parse response stream",
            ),
            (
                ChatgptError::ResponsesStreamEnded,
                "clean_eof",
                true,
                "stream error: responses SSE stream ended before a terminal event",
                "responses SSE stream ended before a terminal event",
            ),
        ] {
            let failure = StreamFailure::from_error(error);
            assert_eq!(
                (failure.kind, failure.retryable),
                (kind, retryable),
                "{message}"
            );
            assert_eq!(failure.message, message);
            assert_eq!(failure.diagnostic, diagnostic);
        }
    }

    #[test]
    fn a_failure_the_service_reports_is_retried_only_when_it_says_it_will_pass() {
        for (error, message, retryable) in [
            (
                json!({ "message": "Our servers are currently overloaded.", "type": "server_error" }),
                "Our servers are currently overloaded.",
                true,
            ),
            (
                json!({ "message": "Unsupported parameter", "code": "unsupported_parameter" }),
                "Unsupported parameter",
                false,
            ),
            (json!({}), "response.failed", false),
        ] {
            let failure = StreamFailure::reported(&json!({ "error": error }));
            assert_eq!(
                (failure.message.as_str(), failure.retryable),
                (message, retryable)
            );
        }
    }
}
