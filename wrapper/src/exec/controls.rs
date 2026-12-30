//! What the caller of `nefor exec` wants of the session, one JSON object per line. It comes from
//! stdin, or from whoever is connected to the control socket, who is also shown what happens.

use std::io::{self, BufRead as _};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

use crate::args::ExecOptions;

/// All but `Stop` are for the config, in the same form.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Control {
    Prompt { text: String },
    Steer { text: String },
    Cancel {},
    Compact {},
    Usage {},
    Stop {},
}

pub(super) enum Command {
    /// Somebody has connected to the control socket.
    Attach,
    Control(Control),
}

pub(crate) enum Controls {
    /// A one-shot run leaves stdin to its caller, such as a shell's `while read` loop.
    None,
    Stdin(mpsc::UnboundedReceiver<String>),
    Socket {
        listener: UnixListener,
        /// One at a time. The next one waits until this one leaves.
        client: Option<Lines<BufReader<UnixStream>>>,
        _file: SocketFile,
    },
}

/// Deleted when `nefor` ends.
pub(crate) struct SocketFile(PathBuf);

impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Debug, Error)]
#[error("control socket {path}: {source}")]
pub(crate) struct SocketError {
    path: PathBuf,
    source: io::Error,
}

impl Controls {
    pub(super) fn open(options: &ExecOptions) -> Result<Self, SocketError> {
        if let Some(path) = &options.control_socket {
            let listener = UnixListener::bind(path).map_err(|source| SocketError {
                path: path.clone(),
                source,
            })?;
            return Ok(Self::Socket {
                listener,
                client: None,
                _file: SocketFile(path.clone()),
            });
        }
        if options.one_shot {
            return Ok(Self::None);
        }
        // Reading stdin with tokio would keep `nefor` from ending until the next line.
        let (sender, lines) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                match line {
                    Ok(line) => {
                        let _ = sender.send(line);
                    }
                    Err(error) => return eprintln!("nefor: stdin: {error}"),
                }
            }
        });
        Ok(Self::Stdin(lines))
    }

    /// The next one that is valid.
    pub(super) async fn next(&mut self) -> io::Result<Command> {
        loop {
            let Some(line) = self.next_line().await? else {
                return Ok(Command::Attach);
            };
            match parse(&line) {
                Ok(control) => return Ok(Command::Control(control)),
                Err(error) => eprintln!("nefor: invalid control: {error}"),
            }
        }
    }

    /// Or nothing, when somebody has connected.
    async fn next_line(&mut self) -> io::Result<Option<String>> {
        match self {
            Self::None => {}
            Self::Stdin(lines) => {
                if let Some(line) = lines.recv().await {
                    return Ok(Some(line));
                }
            }
            Self::Socket {
                listener, client, ..
            } => {
                if let Some(lines) = client {
                    match lines.next_line().await {
                        Ok(Some(line)) => return Ok(Some(line)),
                        Ok(None) => {}
                        Err(error) => eprintln!("nefor: socket: {error}"),
                    }
                    *client = None;
                }
                let (stream, _) = listener.accept().await?;
                *client = Some(BufReader::new(stream).lines());
                return Ok(None);
            }
        }
        // Nothing more can come, and the session goes on.
        std::future::pending().await
    }

    /// Show what happens to whoever is connected.
    pub(super) async fn show(&mut self, line: &str) {
        let Self::Socket { client, .. } = self else {
            return;
        };
        if let Some(lines) = client {
            let stream = lines.get_mut().get_mut();
            if let Err(error) = stream.write_all(format!("{line}\n").as_bytes()).await {
                eprintln!("nefor: socket: {error}");
                *client = None;
            }
        }
    }
}

#[derive(Debug, Error)]
enum ParseError {
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("empty text")]
    EmptyText,
}

fn parse(line: &str) -> Result<Control, ParseError> {
    let control = serde_json::from_str(line)?;
    if let Control::Prompt { text } | Control::Steer { text } = &control {
        if text.trim().is_empty() {
            return Err(ParseError::EmptyText);
        }
    }
    Ok(control)
}
