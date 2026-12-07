//! The wrapper forwards stamped display events and owns executor loss control.
//! No plugin handshake is performed on this private channel.
use super::{run_terminal, Ingress, CHANNEL_CAP};
use nefor_plugin_sdk::{TransportError, MAX_FRAME_BYTES};
use nefor_protocol::{private_executor::TerminalControl, Body, Envelope, PluginOutgoing};
use nefor_tui::error::TuiError;
use std::{
    io::{self, BufRead, Read},
    path::PathBuf,
};
use tokio::{io::AsyncWriteExt, sync::mpsc};

fn decode(line: &str) -> Result<super::Incoming, TransportError> {
    if let Ok(TerminalControl::ExecutorLost(loss)) = serde_json::from_str(line) {
        return Ok(super::Incoming::ExecutorLost(loss));
    }
    Ok(super::Incoming::Display(Envelope::parse_line(line)?))
}

pub(super) async fn run(script: Option<&PathBuf>) -> Result<(), TuiError> {
    let (to_terminal, terminal_input) = mpsc::channel(CHANNEL_CAP);
    // A parked local quit must not wait for the wrapper to close stdin:
    // the wrapper is itself waiting for this process to exit.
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
                        Ok(text) => decode(text.trim()),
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
    let (recovery_out, mut recovery_in) = mpsc::channel::<super::recovery::Request>(1);
    let write = async {
        let mut stdout = tokio::io::stdout();
        loop {
            let mut frame = tokio::select! {
                // Finish old terminal egress before emitting the token-bound
                // request. The parked wrapper drops that old prefix.
                biased;
                message = from_terminal.recv() => match message {
                    Some(PluginOutgoing { body: Body::Event(mut body), .. }) => match body.remove("next_session") {
                        Some(request) => serde_json::json!({"next_session": request}),
                        None => serde_json::json!({"input": body}),
                    },
                    Some(_) => continue,
                    None => break,
                },
                Some(request) = recovery_in.recv() => serde_json::json!({
                    "generation": request.generation,
                    "recover_session": {
                        "request_id": request.id,
                        "resume": request.resume,
                        "permission_mode": request.mode,
                    },
                }),
            }.to_string();
            frame.push('\n');
            stdout.write_all(frame.as_bytes()).await?;
            stdout.flush().await?;
        }
        Ok::<_, TuiError>(())
    };
    tokio::try_join!(
        run_terminal(
            script,
            terminal_output,
            Ingress {
                display: terminal_input,
                recovery: recovery_out,
            }
        ),
        write
    )?;
    Ok(())
}
