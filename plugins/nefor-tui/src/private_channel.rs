//! The private frontend channel carries one JSON object per line.
use serde::Serialize;
use tokio::{
    io::{split, AsyncWriteExt, DuplexStream},
    sync::mpsc,
};

use crate::{error::TuiError, input_protocol::Input, terminal::run_terminal};

#[derive(Serialize)]
struct InputFrame {
    input: Input,
}

/// Draw on the controlling terminal until a close command or channel EOF.
/// Keep the same stream across sessions and await this task before exiting
/// so the terminal is restored.
pub async fn run(stream: DuplexStream) -> Result<(), TuiError> {
    let (reader, mut writer) = split(stream);
    let (out, mut inputs) = mpsc::unbounded_channel();
    // Input can back up during a session switch. Keep reading display frames
    // (including close) even when the supervisor isn't reading input.
    let write = async {
        while let Some(input) = inputs.recv().await {
            writer.write_all(&encode_input(input)?).await?;
        }
        Ok(())
    };
    tokio::select! {
        result = run_terminal(out, reader) => result,
        result = write => result,
    }
}

pub(super) fn encode_input(input: Input) -> Result<Vec<u8>, TuiError> {
    let mut bytes = serde_json::to_vec(&InputFrame { input })?;
    bytes.push(b'\n');
    Ok(bytes)
}
