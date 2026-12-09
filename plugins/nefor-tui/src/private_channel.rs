//! The wrapper forwards stamped display events.
//! No plugin handshake is performed on this private channel.
use super::{run_terminal, CHANNEL_CAP};
use nefor_plugin_sdk::{TransportError, MAX_FRAME_BYTES};
use nefor_protocol::{Body, Envelope, PluginOutgoing};
use nefor_tui::error::TuiError;
use std::{
    io::{self, BufRead, Read},
    path::PathBuf,
};
use tokio::{io::AsyncWriteExt, sync::mpsc};

pub(super) async fn run(script: Option<&PathBuf>) -> Result<(), TuiError> {
    let (to_terminal, terminal_input) = mpsc::channel(CHANNEL_CAP);
    std::thread::Builder::new()
        .name("private-stdin".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            let mut line = Vec::new();
            loop {
                line.clear();
                let frame = match (&mut stdin)
                    .take(MAX_FRAME_BYTES as u64)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) => break,
                    Ok(bytes) if line.last() != Some(&b'\n') => {
                        let error = if bytes == MAX_FRAME_BYTES {
                            TransportError::FrameTooLarge {
                                bytes: bytes + 1,
                                limit_bytes: MAX_FRAME_BYTES,
                            }
                        } else {
                            io::Error::from(io::ErrorKind::UnexpectedEof).into()
                        };
                        let _ = to_terminal.blocking_send(Err(error));
                        break;
                    }
                    Ok(_) => match std::str::from_utf8(&line) {
                        Ok(text) if text.trim().is_empty() => continue,
                        Ok(text) => Envelope::parse_line(text.trim()).map_err(Into::into),
                        Err(_) => Err(TransportError::InvalidUtf8),
                    },
                    Err(error) => Err(error.into()),
                };
                let terminal_error =
                    matches!(&frame, Err(error) if !matches!(error, TransportError::Parse(_)));
                if to_terminal.blocking_send(frame).is_err() || terminal_error {
                    break;
                }
            }
        })?;
    let (terminal_output, mut from_terminal) = mpsc::channel::<PluginOutgoing>(CHANNEL_CAP);
    let write = async {
        let mut stdout = tokio::io::stdout();
        loop {
            let mut frame = match from_terminal.recv().await {
                Some(PluginOutgoing {
                    body: Body::Event(mut body),
                    ..
                }) => match body.remove("next_session") {
                    Some(request) => serde_json::json!({"next_session": request}),
                    None => serde_json::json!({"input": body}),
                },
                Some(_) => continue,
                None => break,
            }
            .to_string();
            frame.push('\n');
            stdout.write_all(frame.as_bytes()).await?;
            stdout.flush().await?;
        }
        Ok::<_, TuiError>(())
    };
    tokio::try_join!(run_terminal(script, terminal_output, terminal_input), write)?;
    Ok(())
}
