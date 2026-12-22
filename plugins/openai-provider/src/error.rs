//! Domain errors for openai-provider.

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
}
