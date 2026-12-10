//! The private frontend channel carries one JSON object per line.
use std::io::{self, BufRead};

use nefor_tui::{error::TuiError, input_protocol::Input, view_protocol::DisplayFrame};
use serde::Serialize;
use tokio::{io::AsyncWriteExt, sync::mpsc};

use super::run_terminal;

const CHANNEL_CAP: usize = 128;

pub(super) async fn run() -> Result<(), TuiError> {
    let (to_terminal, terminal_input) = mpsc::channel(CHANNEL_CAP);
    // A stdin read can stay blocked after an actor requests close; this reader
    // is not part of the Tokio runtime shutdown.
    std::thread::Builder::new()
        .name("private-stdin".into())
        .spawn(move || {
            let stdin = io::stdin().lock();
            for line in stdin.lines() {
                let frame = match line {
                    Ok(line) if line.trim().is_empty() => continue,
                    Ok(line) => serde_json::from_str::<DisplayFrame>(&line).map_err(TuiError::from),
                    Err(error) => {
                        let _ = to_terminal.blocking_send(Err(error.into()));
                        break;
                    }
                };
                if to_terminal.blocking_send(frame).is_err() {
                    break;
                }
            }
        })?;
    let (terminal_output, mut from_terminal) = mpsc::channel(CHANNEL_CAP);
    let write = async {
        let mut stdout = tokio::io::stdout();
        while let Some(input) = from_terminal.recv().await {
            stdout.write_all(&encode_input(input)?).await?;
            stdout.flush().await?;
        }
        Ok::<_, TuiError>(())
    };
    tokio::try_join!(run_terminal(terminal_output, terminal_input), write)?;
    Ok(())
}

pub(super) fn encode_input(input: Input) -> Result<Vec<u8>, TuiError> {
    #[derive(Serialize)]
    struct Frame {
        input: Input,
    }
    let mut bytes = serde_json::to_vec(&Frame { input })?;
    bytes.push(b'\n');
    Ok(bytes)
}
