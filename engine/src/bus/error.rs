//! Broker-internal error types.

/// Errors produced by the bus broker.
#[derive(Debug, thiserror::Error)]
pub enum BrokerError {
    #[error("cannot encode bus frame: {0}")]
    Encode(#[from] serde_json::Error),
    #[error(transparent)]
    Name(#[from] nefor_protocol::bus::EmptyProcessName),
    /// Spawning the subprocess failed before we could observe a line
    /// of input (exec not found or permission denied).
    #[error("failed to spawn process {name:?} (command {command:?}): {source}")]
    Spawn {
        name: String,
        command: Vec<String>,
        #[source]
        source: std::io::Error,
    },

    /// Generic IO failure not attributable to a single connection.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
