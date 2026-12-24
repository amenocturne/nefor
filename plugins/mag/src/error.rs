/// Errors the mag plugin can fail with.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MagError {
    /// Reading a line from stdin failed.
    #[error("stdin read failed: {0}")]
    Input(#[from] std::io::Error),

    /// The stdout writer stopped, so nothing more can be written.
    #[error("stdout writer closed")]
    WriterClosed,

    #[error("MAG compiler task failed: {0}")]
    CompilerTask(#[from] tokio::task::JoinError),

    /// The graph runtime refused or failed a call.
    #[error("graph runtime: {0}")]
    Graph(String),
}
