//! HTTP + SSE client for the OpenAI Responses endpoint
//! (`https://chatgpt.com/backend-api/codex/responses`).
//!
//! Phase 3 surface area is **library code only**: types for the
//! request body, a header builder, a streaming HTTP client, and a
//! typed SSE event enum. NCP wiring and the chat event-loop land in
//! Phase 4.
//!
//! ```text
//! use chatgpt_provider::responses::{
//!     ResponsesApiRequest, ResponsesClient, ResponsesTurnContext,
//! };
//!
//! let client = ResponsesClient::new(
//!     "https://chatgpt.com/backend-api/codex".into(),
//!     installation_id,
//!     "nefor_cli_rs".into(),
//! );
//! let mut turn = ResponsesTurnContext::new(session_id, thread_id);
//! let mut stream = client.stream(&request, &auth_snapshot, &mut turn).await?;
//! while let Some(event) = stream.next().await { ... }
//! ```

pub mod headers;
pub mod request;
pub mod stream;
pub mod usage;

use std::error::Error as _;
use std::pin::Pin;
use std::time::{Duration, Instant};

use futures::stream::StreamExt;
use rand::Rng;

pub use headers::{build_headers, default_user_agent};
pub use nefor_sse::SseBuffer;
pub use request::{
    MessageContent, Reasoning, ReasoningEffort, ReasoningSummary, ReasoningSummaryPart,
    ResponseItem, ResponsesApiRequest, TextControls, Verbosity, WebSearchAction,
};
pub use stream::{parse_sse_frame, ResponseEvent, ResponseStream};
pub use usage::{UsageCredits, UsageRateLimit, UsageSnapshot, UsageWindow};

use serde::Deserialize;

use crate::auth::AuthSnapshot;
use crate::error::ChatgptError;

pub struct ResponsesTurnContext {
    session_id: String,
    thread_id: String,
    turn_state: Option<String>,
}

impl ResponsesTurnContext {
    pub fn new(session_id: impl Into<String>, thread_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            thread_id: thread_id.into(),
            turn_state: None,
        }
    }

    fn add_headers(&self, headers: &mut reqwest::header::HeaderMap) -> Result<(), ChatgptError> {
        headers::add_turn_headers(
            headers,
            &self.session_id,
            &self.thread_id,
            self.turn_state.as_deref(),
        )
    }

    fn capture_response_headers(&mut self, headers: &reqwest::header::HeaderMap) {
        if self.turn_state.is_some() {
            return;
        }
        self.turn_state = headers
            .get(headers::X_CODEX_TURN_STATE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
    }
}

/// Minimal subset of the model metadata returned by
/// `GET /models`. The real `ModelInfo` codex defines has 30+ fields;
/// nefor only needs the user-facing identity, ordering hints, and the
/// capability bits we actually act on.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ModelEntry {
    pub slug: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Lower values rank earlier in codex's UI. Optional because the
    /// backend may omit it for some tiers.
    #[serde(default)]
    pub priority: Option<i32>,
    /// Whether this model accepts the `reasoning.summary` parameter on
    /// the Responses endpoint. The Codex backend is the authoritative
    /// source — some gpt-5 family slugs (`gpt-5.3-codex-spark`) reject
    /// it even though the slug prefix would suggest support. Default
    /// `false` so an unknown / missing field never tries to send the
    /// param: the worst case is a model that COULD reason without a
    /// summary visible, which is strictly safer than a 400.
    #[serde(default)]
    pub supports_reasoning_summaries: bool,
    /// Whether this model can emit multiple tool calls in one assistant
    /// turn. Default `true` preserves the async tool contract when a
    /// model-list entry omits the flag; the live Responses endpoint is
    /// still the authority for specific slugs that say otherwise.
    #[serde(default = "default_supports_parallel_tool_calls")]
    pub supports_parallel_tool_calls: bool,
    /// Context window size if the backend reports it.
    #[serde(default, alias = "max_input_tokens", alias = "context_window")]
    pub context_length: Option<u64>,
    /// Advertised extended maximum, independent of the regular context window.
    #[serde(default)]
    pub max_context_window: Option<u64>,
}

fn default_supports_parallel_tool_calls() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct ModelsResponse {
    models: Vec<ModelEntry>,
}

#[derive(Debug, serde::Serialize)]
pub struct CompactRequest {
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub instructions: String,
    #[serde(serialize_with = "request::serialize_request_items")]
    pub input: Vec<ResponseItem>,
    pub tools: Vec<serde_json::Value>,
    pub parallel_tool_calls: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Reasoning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_cache_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<TextControls>,
}

/// Default base URL for the ChatGPT-subscription Responses endpoint.
/// The full URL is `{base}/responses`. Pulled into a constant so tests
/// can override.
pub const DEFAULT_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";

/// Originator string emitted on the `originator` header. Codex uses
/// `codex_cli_rs`; nefor uses its own value so server-side analytics
/// can distinguish callers.
pub const DEFAULT_ORIGINATOR: &str = "nefor_cli_rs";

/// `client_version` query param sent on `/models`. The backend gates
/// each model on a `minimal_client_version`, so sending our actual
/// crate version (`0.1.0`) gets back only the oldest model. We instead
/// claim parity with a current codex CLI release so the model list
/// matches what `codex --model` shows on the same account. Bump this
/// alongside codex's releases.
pub const CODEX_COMPAT_CLIENT_VERSION: &str = "0.170.0";

/// Retry policy for the initial POST to `/responses` and `/models`.
/// Codex's cloud edge (Envoy) does its own short internal retries and
/// then returns 503 — without a second layer of retries on our side a
/// single momentary backend hiccup propagates straight to the user as
/// `chat.error` and ends the turn.
///
/// Only the *initial* HTTP exchange is retried. Once the SSE stream
/// has yielded bytes, mid-stream failures route through a different
/// code path (`ResponsesStreamRead`) and are only recoverable by the
/// dispatcher by discarding and replaying the provisional provider attempt.
///
/// Budget-driven (not attempt-count-driven): keep retrying as long as
/// the next backoff would still fit inside the 5-minute window. Backoff
/// doubles (1s → 2s → 4s → … → 30s cap), so the schedule is roughly
/// `[1, 2, 4, 8, 16, 30, 30, 30, ...]` and gives up after ~10 attempts
/// once the cap dominates. Cancellation is handled by the caller
/// dropping the task — `tokio::time::sleep` is cancellation-safe.
const RETRY_BUDGET_MS: u64 = 5 * 60 * 1_000;
const RETRY_BASE_DELAY_MS: u64 = 1_000;
const RETRY_MAX_DELAY_MS: u64 = 30_000;
const RETRY_JITTER_MS: i64 = 500;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Time-to-first-byte cap per attempt. This covers only the window from
/// "request sent" to "response headers received"; post-header body silence is
/// bounded independently by [`DEFAULT_SSE_IDLE_TIMEOUT`]. A 16-minute header
/// hang (observed in production via a proxy/VPN layer) is the failure mode this
/// prevents.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum silence between post-header SSE body chunks. Any received bytes,
/// including keepalive comments that do not decode into a Responses event,
/// reset the timer.
pub const DEFAULT_SSE_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// HTTP client for the Responses endpoint.
///
/// One instance is reused across requests — `reqwest::Client` is
/// already an `Arc` under the hood, so cloning is cheap if a caller
/// needs to share it.
#[derive(Debug, Clone)]
pub struct ResponsesClient {
    http: reqwest::Client,
    base_url: String,
    installation_id: String,
    originator: String,
    sse_idle_timeout: Duration,
}

impl ResponsesClient {
    pub fn new(
        base_url: String,
        installation_id: String,
        originator: String,
    ) -> Result<Self, ChatgptError> {
        let (builder, roots) = nefor_provider_http::client_builder()?;
        tracing::info!(
            native_roots = roots.loaded,
            rejected_native_roots = roots.rejected,
            "provider HTTPS trust initialized"
        );
        let http = builder.connect_timeout(CONNECT_TIMEOUT).build()?;
        Ok(Self {
            http,
            base_url,
            installation_id,
            originator,
            sse_idle_timeout: DEFAULT_SSE_IDLE_TIMEOUT,
        })
    }

    /// Variant that lets the caller bring their own `reqwest::Client`
    /// (useful for shared connection pools and middleware).
    pub fn with_http(
        http: reqwest::Client,
        base_url: String,
        installation_id: String,
        originator: String,
    ) -> Self {
        Self::with_http_and_idle_timeout(
            http,
            base_url,
            installation_id,
            originator,
            DEFAULT_SSE_IDLE_TIMEOUT,
        )
    }

    /// Variant for integrations that need an explicit post-header idle bound;
    /// normal provider construction uses the conservative default.
    pub fn with_http_and_idle_timeout(
        http: reqwest::Client,
        base_url: String,
        installation_id: String,
        originator: String,
        sse_idle_timeout: Duration,
    ) -> Self {
        Self {
            http,
            base_url,
            installation_id,
            originator,
            sse_idle_timeout,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn installation_id(&self) -> &str {
        &self.installation_id
    }

    pub fn originator(&self) -> &str {
        &self.originator
    }

    pub(crate) fn http_client(&self) -> reqwest::Client {
        self.http.clone()
    }

    /// POST the request and return a typed SSE stream.
    ///
    /// On any non-2xx response, drains the body once and surfaces it
    /// as [`ChatgptError::ResponsesEndpoint`] *before* yielding any
    /// stream items — callers can pattern-match on the first error
    /// rather than juggling state across `Option<Result>`s.
    ///
    /// Transient failures (502/503/504 + connection/timeout errors) are
    /// retried with exponential backoff inside a 5-minute budget; see
    /// the `RETRY_*` constants above for the policy.
    pub async fn stream(
        &self,
        request: &ResponsesApiRequest,
        auth: &AuthSnapshot,
        turn: &mut ResponsesTurnContext,
    ) -> Result<ResponseStream, ChatgptError> {
        let url = format!("{}/responses", self.base_url.trim_end_matches('/'));

        let response = self
            .post_with_retry(
                &url,
                |builder| builder.json(request),
                auth,
                "responses",
                Some(turn),
            )
            .await?;

        turn.capture_response_headers(response.headers());
        let usage = UsageSnapshot::from_headers(response.headers());
        let status = response.status().as_u16();
        let byte_stream = response.bytes_stream();
        let parsed = parse_byte_stream(byte_stream, self.sse_idle_timeout);
        let mut stream = ResponseStream::new(Box::pin(parsed), usage);
        stream.status = Some(status);
        Ok(stream)
    }

    pub async fn usage(&self, auth: &AuthSnapshot) -> Result<UsageSnapshot, ChatgptError> {
        let url = usage_url(&self.base_url);
        let mut headers = headers::build_headers(auth, &self.installation_id, &self.originator)?;
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        let response = self
            .http
            .get(&url)
            .headers(headers)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            return Err(http_error_from_response(response, status).await);
        }
        response.json().await.map_err(ChatgptError::from)
    }

    /// POST a request to `url` with retry-on-transient-failure. Rebuilds
    /// the request from scratch on each attempt because `RequestBuilder`
    /// is consumed by `.send()` and serialised bodies aren't trivially
    /// clonable. `build_body` lets callers inject `.json(...)` or any
    /// other body shape per attempt.
    async fn post_with_retry<F>(
        &self,
        url: &str,
        build_body: F,
        auth: &AuthSnapshot,
        op: &str,
        turn: Option<&ResponsesTurnContext>,
    ) -> Result<reqwest::Response, ChatgptError>
    where
        F: Fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
    {
        let started = Instant::now();
        let mut attempt: u32 = 0;
        loop {
            let mut headers =
                headers::build_headers(auth, &self.installation_id, &self.originator)?;
            if let Some(turn) = turn {
                turn.add_headers(&mut headers)?;
            }
            let builder = self.http.post(url).headers(headers);
            let send_result =
                tokio::time::timeout(REQUEST_TIMEOUT, build_body(builder).send()).await;

            match send_result {
                Ok(Ok(resp)) if resp.status().is_success() => return Ok(resp),
                Ok(Ok(resp)) => {
                    let status = resp.status().as_u16();
                    let retry_after = retry_after_seconds(resp.headers());
                    let endpoint_error = http_error_from_response(resp, status).await;
                    let terminal_quota = match &endpoint_error {
                        ChatgptError::ResponsesEndpoint { body, .. } => {
                            response_signals_terminal_quota_denial(status, body)
                        }
                        _ => false,
                    };
                    if !is_transient_status(status) || terminal_quota {
                        return Err(endpoint_error);
                    }
                    let next_delay = retry_delay(attempt, retry_after);
                    if !budget_allows(started, next_delay) {
                        tracing::warn!(
                            op,
                            attempt = attempt + 1,
                            status,
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            budget_ms = RETRY_BUDGET_MS,
                            "retry budget exhausted; surfacing error",
                        );
                        return Err(endpoint_error);
                    }
                    tracing::warn!(
                        op,
                        attempt = attempt + 1,
                        status,
                        delay_ms = next_delay.as_millis() as u64,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "transient HTTP failure; retrying after backoff",
                    );
                    tokio::time::sleep(next_delay).await;
                    attempt += 1;
                }
                Ok(Err(e)) => {
                    if !is_transient_transport(&e) {
                        return Err(e.into());
                    }
                    let next_delay = retry_delay(attempt, None);
                    if !budget_allows(started, next_delay) {
                        tracing::warn!(
                            op, attempt = attempt + 1,
                            error = %e,
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            budget_ms = RETRY_BUDGET_MS,
                            "retry budget exhausted; surfacing error",
                        );
                        return Err(e.into());
                    }
                    tracing::warn!(
                        op, attempt = attempt + 1,
                        error = %e,
                        delay_ms = next_delay.as_millis() as u64,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "network error; retrying after backoff",
                    );
                    tokio::time::sleep(next_delay).await;
                    attempt += 1;
                }
                Err(_) => {
                    let next_delay = retry_delay(attempt, None);
                    if !budget_allows(started, next_delay) {
                        tracing::warn!(
                            op,
                            attempt = attempt + 1,
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            budget_ms = RETRY_BUDGET_MS,
                            "retry budget exhausted after response-header timeout; surfacing error",
                        );
                        return Err(ChatgptError::ResponsesStreamRead(format!(
                            "timed out waiting for response headers after {}s",
                            REQUEST_TIMEOUT.as_secs()
                        )));
                    }
                    tracing::warn!(
                        op,
                        attempt = attempt + 1,
                        delay_ms = next_delay.as_millis() as u64,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "response-header timeout; retrying after backoff",
                    );
                    tokio::time::sleep(next_delay).await;
                    attempt += 1;
                }
            }
        }
    }

    /// GET `{base_url}/models` and return the list available to the
    /// authenticated account. Codex's CLI uses the same endpoint for
    /// its `/model` picker. The response shape is `{ "models": [...] }`
    /// with rich metadata per entry; we only need slug + display fields.
    ///
    /// Retries transient failures with the same policy as [`Self::stream`]
    /// — the model picker shouldn't block on a single backend hiccup.
    pub async fn list_models(&self, auth: &AuthSnapshot) -> Result<Vec<ModelEntry>, ChatgptError> {
        let url = format!(
            "{}/models?client_version={}",
            self.base_url.trim_end_matches('/'),
            CODEX_COMPAT_CLIENT_VERSION,
        );

        let started = Instant::now();
        let mut attempt: u32 = 0;
        let response = loop {
            let headers = headers::build_headers(auth, &self.installation_id, &self.originator)?;
            let send_result = self
                .http
                .get(&url)
                .headers(headers)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await;
            match send_result {
                Ok(resp) if resp.status().is_success() => break resp,
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let retry_after = retry_after_seconds(resp.headers());
                    let endpoint_error = http_error_from_response(resp, status).await;
                    let terminal_quota = match &endpoint_error {
                        ChatgptError::ResponsesEndpoint { body, .. } => {
                            response_signals_terminal_quota_denial(status, body)
                        }
                        _ => false,
                    };
                    if !is_transient_status(status) || terminal_quota {
                        return Err(endpoint_error);
                    }
                    let next_delay = retry_delay(attempt, retry_after);
                    if !budget_allows(started, next_delay) {
                        tracing::warn!(
                            op = "list_models",
                            attempt = attempt + 1,
                            status,
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            budget_ms = RETRY_BUDGET_MS,
                            "retry budget exhausted; surfacing error",
                        );
                        return Err(endpoint_error);
                    }
                    tracing::warn!(
                        op = "list_models",
                        attempt = attempt + 1,
                        status,
                        delay_ms = next_delay.as_millis() as u64,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "transient HTTP failure; retrying after backoff",
                    );
                    tokio::time::sleep(next_delay).await;
                    attempt += 1;
                }
                Err(e) => {
                    if !is_transient_transport(&e) {
                        return Err(e.into());
                    }
                    let next_delay = retry_delay(attempt, None);
                    if !budget_allows(started, next_delay) {
                        tracing::warn!(
                            op = "list_models", attempt = attempt + 1,
                            error = %e,
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            budget_ms = RETRY_BUDGET_MS,
                            "retry budget exhausted; surfacing error",
                        );
                        return Err(e.into());
                    }
                    tracing::warn!(
                        op = "list_models", attempt = attempt + 1,
                        error = %e,
                        delay_ms = next_delay.as_millis() as u64,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "network error; retrying after backoff",
                    );
                    tokio::time::sleep(next_delay).await;
                    attempt += 1;
                }
            }
        };

        let parsed: ModelsResponse = response.json().await.map_err(|e| {
            ChatgptError::ResponsesStreamParse(format!("decode /models response: {e}"))
        })?;
        Ok(parsed.models)
    }

    /// POST `{base_url}/responses` with the native compaction trigger and
    /// return the single opaque compaction item from the SSE response.
    pub async fn compact_v2(
        &self,
        request: &ResponsesApiRequest,
        auth: &AuthSnapshot,
        turn: &mut ResponsesTurnContext,
    ) -> Result<Vec<ResponseItem>, ChatgptError> {
        let mut stream = self.stream(request, auth, turn).await?;
        let mut compacted = Vec::new();
        let mut completed = false;
        while let Some(event) = stream.next().await {
            match event? {
                ResponseEvent::OutputItemDone {
                    item: item @ ResponseItem::Compaction { .. },
                    ..
                }
                | ResponseEvent::OutputItemDone {
                    item:
                        item @ ResponseItem::ContextCompaction {
                            encrypted_content: Some(_),
                            ..
                        },
                    ..
                } => compacted.push(item),
                ResponseEvent::Completed { .. } => completed = true,
                _ => {}
            }
        }
        if !completed {
            return Err(ChatgptError::ResponsesStreamParse(
                "compaction stream closed before response.completed".into(),
            ));
        }
        if compacted.len() != 1 {
            return Err(ChatgptError::ResponsesStreamParse(format!(
                "compaction response expected one supported compaction item, got {}",
                compacted.len()
            )));
        }
        Ok(compacted)
    }

    /// POST `{base_url}/responses/compact` and return the native
    /// compacted Responses items. ChatGPT's Codex backend historically
    /// returned the compacted item list directly; the public API wraps
    /// it in an object with `output`, so we accept both shapes.
    pub async fn compact(
        &self,
        request: &CompactRequest,
        auth: &AuthSnapshot,
        turn: &ResponsesTurnContext,
    ) -> Result<Vec<ResponseItem>, ChatgptError> {
        let url = format!("{}/responses/compact", self.base_url.trim_end_matches('/'));
        let response = self
            .post_with_retry(
                &url,
                |builder| builder.json(request),
                auth,
                "responses.compact",
                Some(turn),
            )
            .await?;
        let value: serde_json::Value = response.json().await.map_err(|e| {
            ChatgptError::ResponsesStreamParse(format!("decode /responses/compact response: {e}"))
        })?;
        compact_items_from_value(value)
    }
}

fn usage_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    match base.strip_suffix("/codex") {
        Some(backend_root) => format!("{backend_root}/wham/usage"),
        None => format!("{base}/usage"),
    }
}

fn compact_items_from_value(value: serde_json::Value) -> Result<Vec<ResponseItem>, ChatgptError> {
    if value.is_array() {
        return serde_json::from_value(value).map_err(|e| {
            ChatgptError::ResponsesStreamParse(format!("decode compacted item list: {e}"))
        });
    }
    let Some(output) = value.get("output").cloned() else {
        return Err(ChatgptError::ResponsesStreamParse(
            "compact response missing `output`".into(),
        ));
    };
    serde_json::from_value(output).map_err(|e| {
        ChatgptError::ResponsesStreamParse(format!("decode compact response output: {e}"))
    })
}

/// Retry rate limiting and server-side failures. Request/schema failures use
/// 4xx responses and remain terminal; quota-shaped 429 bodies are separated
/// below because they require an external account change.
pub(crate) fn is_transient_status(status: u16) -> bool {
    status == 429 || (500..600).contains(&status)
}

pub(crate) fn response_signals_terminal_quota_denial(status: u16, body: &str) -> bool {
    if status != 429 {
        return false;
    }
    let normalized = body.to_ascii_lowercase();
    let names_resource = ["quota", "credit", "balance", "budget"]
        .iter()
        .any(|resource| normalized.contains(resource));
    let names_terminal_state = ["exhausted", "depleted", "insufficient"]
        .iter()
        .any(|state| normalized.contains(state));

    (names_resource && names_terminal_state)
        || normalized.contains("billing_hard_limit")
        || normalized.contains("billing hard limit")
        || normalized.contains("payment required")
}

/// Whether a `reqwest::Error` reflects a transient transport-level
/// failure worth retrying. `is_connect()` alone misses the broader
/// "couldn't even get the request out" cases (DNS, TLS handshake,
/// dropped sockets during write) which reqwest surfaces under
/// `is_request()` — those have the user-visible "error sending request
/// for url …" string. `is_timeout()` covers the read-timeout class.
/// Anything else (builder errors, decode errors, redirect loops) is
/// permanent and surfaces immediately.
fn is_transient_transport(e: &reqwest::Error) -> bool {
    e.is_connect() || e.is_timeout() || e.is_request()
}

/// Parse a numeric `Retry-After: <seconds>` header. RFC 7231 also
/// allows an HTTP-date form; ChatGPT's edge emits the numeric form, so
/// we only handle that variant. Returns `None` on missing/unparseable.
fn retry_after_seconds(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

/// Drain a non-2xx response body and wrap it as a
/// [`ChatgptError::ResponsesEndpoint`]. Pulled out so the retry loop's
/// "give up" and "no-retry, surface immediately" arms share one shape
/// for body capture.
async fn http_error_from_response(resp: reqwest::Response, status: u16) -> ChatgptError {
    let body = resp
        .text()
        .await
        .unwrap_or_else(|_| "<unreadable response body>".to_string());
    ChatgptError::ResponsesEndpoint { status, body }
}

/// Whether the retry budget can absorb one more `next_delay` wait
/// starting from `started`. Conservative: returns true only when the
/// projected elapsed time after the sleep is strictly less than the
/// budget, so a wait that lands exactly on the budget boundary still
/// proceeds — the model-side cost is dominated by the eventual call,
/// not the sleep.
fn budget_allows(started: Instant, next_delay: Duration) -> bool {
    let projected = started.elapsed().saturating_add(next_delay);
    projected < Duration::from_millis(RETRY_BUDGET_MS)
}

/// Exponential backoff with jitter, capped at [`RETRY_MAX_DELAY_MS`].
/// `attempt` is 0-indexed (0 for the first retry after the original
/// failure, 1 for the next, …). When a server-supplied `Retry-After` is
/// available it wins over the computed value.
pub(crate) fn retry_delay(attempt: u32, retry_after_sec: Option<u64>) -> Duration {
    if let Some(s) = retry_after_sec {
        let ms = s.saturating_mul(1_000).min(RETRY_MAX_DELAY_MS);
        return Duration::from_millis(ms);
    }
    // 2^attempt with saturation: attempt=0→1×, 1→2×, 2→4×, … Clamps at
    // u32::MAX worth of shift so a hypothetical large `attempt` doesn't
    // wrap; the result is then clamped to RETRY_MAX_DELAY_MS anyway.
    let shift = attempt.min(32);
    let factor = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
    let base = RETRY_BASE_DELAY_MS.saturating_mul(factor);
    let capped = base.min(RETRY_MAX_DELAY_MS);
    let jitter = rand::thread_rng().gen_range(-RETRY_JITTER_MS..=RETRY_JITTER_MS);
    let with_jitter = (capped as i64 + jitter).max(0) as u64;
    Duration::from_millis(with_jitter)
}

/// Glue: take a reqwest byte-stream and yield typed events as the
/// bytes are consumed. Buffers across chunk boundaries; carries a
/// `[DONE]` sentinel through as a clean stream end.
fn parse_byte_stream<S>(
    byte_stream: S,
    idle_timeout: Duration,
) -> impl futures::Stream<Item = Result<ResponseEvent, ChatgptError>> + Send + 'static
where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send + 'static,
{
    let buffer = SseBuffer::new();
    futures::stream::unfold(
        (Box::pin(byte_stream) as Pin<Box<S>>, buffer, Vec::new()),
        move |(mut byte_stream, mut buffer, mut pending)| async move {
            loop {
                // Drain any frames produced by previous reads before
                // pulling more bytes from the wire.
                if let Some(event) = pop_pending(&mut pending) {
                    return Some((event, (byte_stream, buffer, pending)));
                }
                match tokio::time::timeout(idle_timeout, byte_stream.next()).await {
                    Ok(Some(Ok(chunk))) => {
                        buffer.push(&chunk);
                        for frame in buffer.drain() {
                            match frame {
                                Ok(frame) => {
                                    if let Some(parsed) = parse_sse_frame(&frame.data) {
                                        pending.push(parsed);
                                    }
                                }
                                Err(err) => pending
                                    .push(Err(ChatgptError::ResponsesStreamParse(err.to_string()))),
                            }
                        }
                    }
                    Ok(Some(Err(err))) => {
                        return Some((
                            Err(ChatgptError::ResponsesStreamRead(reqwest_error_detail(
                                &err,
                            ))),
                            (byte_stream, buffer, pending),
                        ));
                    }
                    Ok(None) => return None,
                    Err(_) => {
                        return Some((
                            Err(ChatgptError::ResponsesStreamIdleTimeout {
                                timeout_ms: idle_timeout.as_millis() as u64,
                            }),
                            (byte_stream, buffer, pending),
                        ));
                    }
                }
            }
        },
    )
}

fn reqwest_error_detail(err: &reqwest::Error) -> String {
    let mut parts = vec![err.to_string()];
    if err.is_timeout() {
        parts.push("timeout=true".into());
    }
    if err.is_connect() {
        parts.push("connect=true".into());
    }
    if err.is_decode() {
        parts.push("decode=true".into());
    }
    if let Some(status) = err.status() {
        parts.push(format!("status={status}"));
    }

    let mut source = err.source();
    while let Some(err) = source {
        parts.push(format!("source: {err}"));
        source = err.source();
    }
    parts.join("; ")
}

fn pop_pending(
    pending: &mut Vec<Result<ResponseEvent, ChatgptError>>,
) -> Option<Result<ResponseEvent, ChatgptError>> {
    if pending.is_empty() {
        None
    } else {
        Some(pending.remove(0))
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};

    #[test]
    fn transient_statuses_cover_rate_limits_and_server_failures() {
        assert!(is_transient_status(429));
        assert!(is_transient_status(500));
        assert!(is_transient_status(502));
        assert!(is_transient_status(503));
        assert!(is_transient_status(504));
        assert!(!is_transient_status(400));
        assert!(!is_transient_status(200));
    }

    #[test]
    fn terminal_quota_denials_are_not_transient_rate_limits() {
        for body in [
            r#"{"error":{"type":"insufficient_quota"}}"#,
            r#"{"message":"Credit balance depleted"}"#,
            r#"{"code":"billing_hard_limit"}"#,
        ] {
            assert!(response_signals_terminal_quota_denial(429, body));
        }
        assert!(!response_signals_terminal_quota_denial(
            429,
            r#"{"message":"rate limit exceeded; try again"}"#,
        ));
        assert!(!response_signals_terminal_quota_denial(
            500,
            r#"{"error":{"type":"insufficient_quota"}}"#,
        ));
    }

    #[test]
    fn retry_after_seconds_parses_numeric_header() {
        let mut h = HeaderMap::new();
        h.insert(RETRY_AFTER, HeaderValue::from_static("12"));
        assert_eq!(retry_after_seconds(&h), Some(12));
    }

    #[test]
    fn retry_after_seconds_handles_missing_and_garbage() {
        assert_eq!(retry_after_seconds(&HeaderMap::new()), None);

        let mut h = HeaderMap::new();
        h.insert(
            RETRY_AFTER,
            HeaderValue::from_static("Wed, 21 Oct 2026 07:28:00 GMT"),
        );
        assert_eq!(retry_after_seconds(&h), None);
    }

    #[test]
    fn retry_delay_doubles_with_attempt() {
        // Compare midpoints (jitter spans ±RETRY_JITTER_MS, capped at
        // RETRY_MAX_DELAY_MS). attempt=0 → ~1s, 1 → ~2s, 2 → ~4s.
        let d0 = retry_delay(0, None);
        let d1 = retry_delay(1, None);
        let d2 = retry_delay(2, None);
        // Lower-bound assertions: each step ≥ prior step's mid - jitter.
        assert!(d0 <= Duration::from_millis(1_000 + RETRY_JITTER_MS as u64));
        assert!(d1 >= Duration::from_millis(2_000 - RETRY_JITTER_MS as u64));
        assert!(d2 >= Duration::from_millis(4_000 - RETRY_JITTER_MS as u64));
    }

    #[test]
    fn retry_delay_caps_at_max() {
        // attempt=10 would be 2^10 × 1s = 1024s — must clamp.
        let d = retry_delay(10, None);
        assert!(d <= Duration::from_millis(RETRY_MAX_DELAY_MS + RETRY_JITTER_MS as u64));
    }

    #[test]
    fn retry_delay_honours_retry_after_over_backoff() {
        // Retry-After: 5s — must use 5s exactly, no jitter, regardless
        // of attempt. The server's hint wins.
        let d = retry_delay(0, Some(5));
        assert_eq!(d, Duration::from_millis(5_000));
        let d = retry_delay(3, Some(5));
        assert_eq!(d, Duration::from_millis(5_000));
    }

    #[test]
    fn retry_delay_caps_retry_after_too() {
        // A pathological Retry-After: 999999s still clamps to our cap.
        let d = retry_delay(0, Some(999_999));
        assert_eq!(d, Duration::from_millis(RETRY_MAX_DELAY_MS));
    }

    #[test]
    fn budget_allows_admits_fresh_start() {
        // A small next-delay against a budget that's barely been
        // touched must always be allowed.
        let started = Instant::now();
        assert!(budget_allows(started, Duration::from_secs(1)));
        assert!(budget_allows(started, Duration::from_secs(30)));
    }

    #[test]
    fn budget_allows_rejects_when_projected_exceeds_window() {
        // Simulate "started long ago" by manually projecting: an Instant
        // earlier than now-(budget) means the next sleep MUST be
        // rejected. We can't time-travel an Instant directly, so check
        // the boundary: a next-delay equal to RETRY_BUDGET_MS from a
        // fresh start projects past the window and is rejected.
        let started = Instant::now();
        assert!(!budget_allows(
            started,
            Duration::from_millis(RETRY_BUDGET_MS),
        ));
        assert!(!budget_allows(
            started,
            Duration::from_millis(RETRY_BUDGET_MS + 1_000),
        ));
    }

    #[test]
    fn turn_context_replays_first_server_routing_token() {
        let mut turn = ResponsesTurnContext::new("session-42", "thread-42");
        let mut initial_headers = HeaderMap::new();
        turn.add_headers(&mut initial_headers).expect("headers");
        assert_eq!(
            initial_headers.get(headers::SESSION_ID).unwrap(),
            "session-42"
        );
        assert_eq!(
            initial_headers.get(headers::THREAD_ID).unwrap(),
            "thread-42"
        );
        assert!(initial_headers.get(headers::X_CODEX_TURN_STATE).is_none());

        let mut response_headers = HeaderMap::new();
        response_headers.insert(
            headers::X_CODEX_TURN_STATE,
            HeaderValue::from_static("sticky-first"),
        );
        turn.capture_response_headers(&response_headers);

        response_headers.insert(
            headers::X_CODEX_TURN_STATE,
            HeaderValue::from_static("sticky-later"),
        );
        turn.capture_response_headers(&response_headers);

        let mut followup_headers = HeaderMap::new();
        turn.add_headers(&mut followup_headers).expect("headers");
        assert_eq!(
            followup_headers.get(headers::X_CODEX_TURN_STATE).unwrap(),
            "sticky-first"
        );
    }
}

#[cfg(test)]
mod model_entry_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn usage_url_uses_wham_sibling_for_codex_backend() {
        assert_eq!(
            usage_url("https://chatgpt.com/backend-api/codex"),
            "https://chatgpt.com/backend-api/wham/usage"
        );
        assert_eq!(
            usage_url("http://127.0.0.1:8080/codex/"),
            "http://127.0.0.1:8080/wham/usage"
        );
    }

    #[test]
    fn model_entry_deserialises_supports_reasoning_summaries() {
        let v = json!({
            "slug": "gpt-5",
            "display_name": "GPT-5",
            "priority": 10,
            "supports_reasoning_summaries": true,
            "supports_parallel_tool_calls": true,
        });
        let m: ModelEntry = serde_json::from_value(v).expect("decode");
        assert_eq!(m.slug, "gpt-5");
        assert!(m.supports_reasoning_summaries);
        assert!(m.supports_parallel_tool_calls);
    }

    #[test]
    fn model_entry_defaults_capabilities_when_absent() {
        // Backend omitting the field MUST default to false so a missing
        // capability never accidentally activates reasoning.
        let v = json!({ "slug": "mystery-model" });
        let m: ModelEntry = serde_json::from_value(v).expect("decode");
        assert!(!m.supports_reasoning_summaries);
        assert!(m.supports_parallel_tool_calls);
    }

    #[test]
    fn model_entry_tolerates_unknown_fields_alongside_known_ones() {
        // The real ModelInfo has 30+ fields; we deserialise a subset.
        // Unknown fields must not break decoding.
        let v = json!({
            "slug": "gpt-5.3-codex-spark",
            "display_name": "Codex Spark",
            "priority": 5,
            "supports_reasoning_summaries": false,
            "supports_parallel_tool_calls": true,
            "shell_type": "default",
            "visibility": "public",
        });
        let m: ModelEntry = serde_json::from_value(v).expect("decode");
        assert_eq!(m.slug, "gpt-5.3-codex-spark");
        assert!(!m.supports_reasoning_summaries);
        assert!(m.supports_parallel_tool_calls);
    }

    #[test]
    fn model_entry_deserialises_parallel_tool_calls_false() {
        let v = json!({
            "slug": "serial-tool-model",
            "supports_parallel_tool_calls": false,
        });
        let m: ModelEntry = serde_json::from_value(v).expect("decode");
        assert!(!m.supports_parallel_tool_calls);
    }
}
