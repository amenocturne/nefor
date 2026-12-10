//! Domain errors for nefor-tui.

#[derive(Debug, thiserror::Error)]
pub enum TuiError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Append(#[from] crate::view_protocol::AppendError),
    #[error("invalid widget description: {0}")]
    InvalidDesc(String),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
