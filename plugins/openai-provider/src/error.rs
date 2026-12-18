//! Domain errors for openai-provider.

use openai_provider::state::ChatsError;

/// All failure modes inside openai-provider.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LlmError {
    #[error("provider task failed: {0}")]
    Task(String),
    #[error(transparent)]
    ProviderHttp(#[from] nefor_provider_toolkit::http::ProviderHttpError),

    #[error("HTTP client build failed: {0}")]
    Http(#[from] reqwest::Error),
    /// Stdio failure: a read error or a closed writer.
    #[error(transparent)]
    Transport(#[from] crate::transport::TransportError),

    /// Bubbled out of a chats-map operation. The dispatcher catches and
    /// translates these into wire-level error events; surfacing them as
    /// a top-level error variant means we don't have to `unwrap` in
    /// production code paths.
    #[error("chat operation failed: {0}")]
    Chats(#[from] ChatsError),
}
