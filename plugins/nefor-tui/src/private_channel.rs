//! The wrapper forwards stamped display events and reads ordinary inputs.
//! No plugin handshake is performed on this private channel.
use super::{run_terminal, Transport, CHANNEL_CAP};
use nefor_plugin_sdk::spawn_stdin_reader;
use nefor_protocol::{Body, PluginOutgoing};
use nefor_tui::error::TuiError;
use std::path::PathBuf;
use tokio::{io::AsyncWriteExt, sync::mpsc};

pub(super) async fn run(script: Option<&PathBuf>) -> Result<(), TuiError> {
    let (to_terminal, terminal_input) = mpsc::channel(CHANNEL_CAP);
    let _reader = spawn_stdin_reader(to_terminal);
    let (terminal_output, mut from_terminal) = mpsc::channel::<PluginOutgoing>(CHANNEL_CAP);
    let write = async {
        let mut stdout = tokio::io::stdout();
        while let Some(message) = from_terminal.recv().await {
            if let Body::Event(body) = message.body {
                let mut body = body;
                let mut frame = match body.remove("next_session") {
                    Some(request) => serde_json::json!({"next_session": request}),
                    None => serde_json::json!({"input": body}),
                }
                .to_string();
                frame.push('\n');
                stdout.write_all(frame.as_bytes()).await?;
                stdout.flush().await?;
            }
        }
        Ok::<_, TuiError>(())
    };
    tokio::try_join!(
        run_terminal(script, Transport::Private, terminal_output, terminal_input),
        write
    )?;
    Ok(())
}
