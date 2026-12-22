//! JSON lines on stdin and stdout.
//!
//! The process writes `{"ready":true}` first. After that it reads one
//! `{"from": <sender>, "body": <message>}` object per line, ignoring any
//! other top-level field, and writes one message body per line.

use serde_json::{Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};

/// One line the plugin writes: a message body.
pub(crate) type Line = Map<String, Value>;

/// One line the plugin reads: a message and the name of its sender.
#[derive(Debug, Clone)]
pub(crate) struct Incoming {
    pub(crate) from: String,
    pub(crate) body: Map<String, Value>,
}

/// A read from stdin: a message, or the read failure that ends input.
pub(crate) type Input = Result<Incoming, std::io::Error>;

/// The writer task has stopped, so nothing more reaches stdout.
#[derive(Debug, thiserror::Error)]
#[error("stdout writer closed")]
pub(crate) struct WriterClosed;

pub(crate) async fn send(out_tx: &mpsc::Sender<Line>, line: Line) -> Result<(), WriterClosed> {
    out_tx.send(line).await.map_err(|_| WriterClosed)
}

pub(crate) fn ready_line() -> Line {
    Line::from_iter([("ready".into(), Value::Bool(true))])
}

/// Write each queued body as one line. A failed write ends the task, which
/// closes the channel: senders observe that as a closed writer.
pub(crate) fn spawn_stdout_writer(
    capacity: usize,
) -> (mpsc::Sender<Line>, tokio::task::JoinHandle<()>) {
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
/// The returned receiver resolves once input has ended.
pub(crate) fn spawn_stdin_reader(tx: mpsc::Sender<Input>) -> oneshot::Receiver<()> {
    let (ended, input_ended) = oneshot::channel();
    std::thread::spawn(move || {
        let _ended: oneshot::Sender<()> = ended;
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
    input_ended
}

pub(crate) fn parse_incoming(line: &str) -> Option<Incoming> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sender_and_body_ignoring_other_fields() {
        let incoming = parse_incoming(
            r#"{"type":"event","from":"engine","ts":"x","body":{"kind":"peer.x","n":1}}"#,
        )
        .expect("parsed");
        assert_eq!(incoming.from, "engine");
        assert_eq!(incoming.body["kind"], "peer.x");
    }

    #[test]
    fn rejects_lines_without_sender_or_object_body() {
        assert!(parse_incoming(r#"{"body":{"kind":"x"}}"#).is_none());
        assert!(parse_incoming(r#"{"from":"a","body":"x"}"#).is_none());
        assert!(parse_incoming("not json").is_none());
        assert!(parse_incoming("[1]").is_none());
    }
}
