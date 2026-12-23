//! Domain errors for chatgpt-provider.

use crate::transport::TransportError;

#[derive(Debug, thiserror::Error)]
pub enum ChatgptError {
    #[error(transparent)]
    ProviderHttp(#[from] nefor_provider_toolkit::http::ProviderHttpError),
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("HTTP transport error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    /// JWT claim payload could not be base64url-decoded.
    #[error("invalid base64 in JWT: {0}")]
    Base64(#[from] base64::DecodeError),

    /// JWT did not have three dot-separated segments, or the payload
    /// segment was missing.
    #[error("malformed JWT: {0}")]
    MalformedJwt(&'static str),

    /// Loopback callback server bind failed on both the preferred and
    /// fallback ports.
    #[error("could not bind loopback OAuth callback server: {0}")]
    BindFailed(String),

    /// The OAuth `state` parameter on the callback did not match the
    /// value we sent in the authorize URL — treat as a possible CSRF
    /// attempt and abort.
    #[error("OAuth state parameter mismatch on /auth/callback")]
    StateMismatch,

    /// Server returned the `error` query param on the callback (e.g.
    /// `access_denied`).
    #[error("OAuth callback returned error: {0}")]
    CallbackError(String),

    #[error("OAuth callback timed out")]
    CallbackTimeout,

    /// Token endpoint returned a non-2xx response.
    #[error("token endpoint returned {status}: {body}")]
    TokenEndpoint { status: u16, body: String },

    /// `data_dir` could not be resolved — neither `$NEFOR_DATA_DIR` is
    /// set nor does the platform expose a user data directory.
    #[error("could not resolve $NEFOR_DATA_DIR or platform data dir")]
    DataDirUnavailable,

    #[error("not signed in to ChatGPT")]
    NotConnected,

    /// `current_access_token()` was called but the store is in
    /// `LoginRequired` — caller must drive the OAuth flow first.
    #[error("no tokens on disk; run `chatgpt-provider login` first")]
    NoTokens,

    /// Refresh-token exchange failed (likely refresh token expired or
    /// revoked).
    #[error("refresh failed: {0}")]
    RefreshFailed(String),

    /// The refresh endpoint could not be reached reliably, or asked us
    /// to retry later. Existing credentials remain usable/recoverable.
    #[error("refresh temporarily unavailable: {0}")]
    RefreshTransient(String),

    /// The Responses endpoint returned a non-2xx status with the body
    /// captured for diagnostics. Surfaced before any SSE frame is
    /// yielded.
    #[error("responses endpoint returned {status}: {body}")]
    ResponsesEndpoint {
        status: u16,
        body: String,
        /// The server's `Retry-After`, within the retry delay cap.
        retry_after: Option<std::time::Duration>,
    },

    /// Mid-stream transport read failure (TCP reset or chunked decoder
    /// error). The attempt is taken back and sent again.
    #[error("responses SSE stream read error: {0}")]
    ResponsesStreamRead(String),

    /// The request was sent, but no response headers arrived in time.
    #[error("no response headers after {timeout_ms}ms")]
    ResponsesHeadersTimeout { timeout_ms: u64 },

    /// Response headers arrived, but the SSE body produced no event for the
    /// configured interval. Kept separate from body-read
    /// failures so diagnostics can distinguish a stalled upstream path from a
    /// reset or truncated transfer.
    #[error("responses SSE stream idle timeout after {timeout_ms}ms without an event")]
    ResponsesStreamIdleTimeout { timeout_ms: u64 },

    /// The transport closed cleanly without a semantic terminal event.
    /// A clean EOF is not proof that the Responses API completed the turn.
    #[error("responses SSE stream ended before a terminal event")]
    ResponsesStreamEnded,

    /// A complete SSE frame arrived, but did not match the schema this
    /// provider understands. Retrying the same request is unlikely to
    /// change the payload shape, so callers should surface this.
    #[error("responses SSE stream parse error: {0}")]
    ResponsesStreamParse(String),

    /// `Authorization: Bearer ...` could not be constructed because the
    /// access token contained bytes that aren't valid in an HTTP header
    /// value. Shouldn't happen with real OAuth tokens — defensive.
    #[error("could not build Authorization header: {0}")]
    InvalidHeader(String),

    /// Stdio failure: a read error or a closed writer.
    #[error(transparent)]
    Transport(#[from] TransportError),
}

impl ChatgptError {
    /// How long the server asked to wait before the next attempt.
    pub fn retry_after(&self) -> Option<std::time::Duration> {
        match self {
            Self::ResponsesEndpoint { retry_after, .. } => *retry_after,
            _ => None,
        }
    }
}

/// Why a request has no answer.
pub(crate) enum Stop {
    /// It failed, and whoever asked is told so.
    Failed(String),
    /// Nobody reads the output any more.
    Unheard(TransportError),
}

impl From<TransportError> for Stop {
    fn from(error: TransportError) -> Self {
        Self::Unheard(error)
    }
}

impl From<String> for Stop {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl Stop {
    /// Splits off the failure that ends the process, not just the request.
    pub(crate) fn settle<T>(result: Result<T, Self>) -> Result<Result<T, String>, TransportError> {
        match result {
            Ok(answer) => Ok(Ok(answer)),
            Err(Self::Failed(message)) => Ok(Err(message)),
            Err(Self::Unheard(error)) => Err(error),
        }
    }
}
