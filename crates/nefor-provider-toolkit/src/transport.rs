//! JSON lines on stdin and stdout.
//!
//! The process first writes `{"ready":true}`. After that it reads one line per
//! message, `{ "from": <sender>, "body": { "kind": ..., ... } }`, and writes
//! one line per message it sends: the body alone. Other top-level fields on an
//! input line are ignored.

use serde_json::{Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

/// One line the provider writes: a message body.
pub type Line = Map<String, Value>;

/// One line the provider reads: a message and the name of its sender.
#[derive(Debug, Clone)]
pub struct Incoming {
    pub from: String,
    pub body: Map<String, Value>,
}

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("stdout writer closed")]
    WriterClosed,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Queue one line for stdout; fails once the writer has stopped.
pub async fn send_line(tx: &mpsc::Sender<Line>, line: Line) -> Result<(), TransportError> {
    tx.send(line)
        .await
        .map_err(|_| TransportError::WriterClosed)
}

pub fn ready_line() -> Line {
    Line::from_iter([("ready".into(), Value::Bool(true))])
}

/// Write each queued body as one line. A failed write ends the task, which
/// closes the channel: senders observe that as a closed writer.
pub fn spawn_stdout_writer(capacity: usize) -> (mpsc::Sender<Line>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = mpsc::channel::<Line>(capacity);
    let handle = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = rx.recv().await {
            let mut text = Value::Object(line).to_string();
            text.push('\n');
            let written = async {
                stdout.write_all(text.as_bytes()).await?;
                stdout.flush().await
            };
            if let Err(error) = written.await {
                tracing::error!(%error, "stdout write failed");
                return;
            }
        }
    });
    (tx, handle)
}

/// Read one `{ "from", "body" }` object per line. A line of another shape is
/// reported and skipped; a read failure ends input after it is passed on.
///
/// Its own thread, because the runtime can't end while tokio's stdin read is
/// blocked: a panic in the main task would leave the process running, silent.
pub fn spawn_stdin_reader(tx: mpsc::Sender<std::io::Result<Incoming>>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let next = match line {
                Ok(line) if line.trim().is_empty() => continue,
                Ok(line) => match parse_incoming(&line) {
                    Some(incoming) => Ok(incoming),
                    None => {
                        tracing::warn!(line = %line.chars().take(200).collect::<String>(),
                            "ignoring a line that is not {{\"from\": string, \"body\": object}}");
                        continue;
                    }
                },
                Err(error) => Err(error),
            };
            let failed = next.is_err();
            if tx.blocking_send(next).is_err() || failed {
                return;
            }
        }
    });
}

fn parse_incoming(line: &str) -> Option<Incoming> {
    let Value::Object(mut fields) = serde_json::from_str::<Value>(line).ok()? else {
        return None;
    };
    let Some(Value::String(from)) = fields.remove("from") else {
        return None;
    };
    let Some(Value::Object(body)) = fields.remove("body") else {
        return None;
    };
    Some(Incoming { from, body })
}
