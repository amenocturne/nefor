/// Why the program ends early.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MagError {
    #[error("--nodes {path}: {reason}")]
    Nodes { path: String, reason: String },
    #[error("no thread for the compiler: {0}")]
    Thread(std::io::Error),
    #[error("the input cannot be read: {0}")]
    Input(std::io::Error),
    #[error("the output cannot be written: {0}")]
    Output(std::io::Error),
}
