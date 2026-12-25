//! What every provider program does around its requests: JSON lines on stdin and stdout, and
//! many requests at a time that can be cancelled.
//!
//! The process first writes `{"ready":true}`. After that it reads one line per
//! message, `{ "from": <sender>, "body": { "kind": ..., ... } }`, and writes
//! one line per message it sends: the body alone. Other top-level fields on an
//! input line are ignored.

use std::collections::HashMap;
use std::fmt::Display;
use std::future::Future;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinError, JoinHandle, JoinSet};

/// A message body.
pub type Line = Map<String, Value>;

/// How many lines wait for the reader before the answers do.
const LINES_AHEAD: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum ProgramError {
    #[error("stdout writer closed")]
    WriterClosed,
    #[error(transparent)]
    Input(#[from] std::io::Error),
    #[error(transparent)]
    Request(#[from] JoinError),
}

/// Write to stderr what goes wrong. Silent while all is well.
pub fn start_logging() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();
}

/// End the process, with the reason on stderr if there is one.
pub fn exit(name: &str, result: Result<(), impl Display>) -> ! {
    if let Err(error) = result {
        eprintln!("{name}: {error}");
        std::process::exit(1);
    }
    // A DNS lookup can still block one of the runtime's threads; don't wait.
    std::process::exit(0);
}

/// An object without its fields that are null.
pub fn known(mut object: Value) -> Value {
    if let Value::Object(fields) = &mut object {
        fields.retain(|_, value| !value.is_null());
    }
    object
}

/// Writes what comes of one request, or of none.
#[derive(Clone)]
pub struct Events {
    request_id: Option<String>,
    lines: mpsc::Sender<Line>,
}

impl Events {
    /// `fields` is an object; those that are null are left out. Nothing is reported when
    /// the output has closed, because the program ends then.
    pub async fn send(&self, kind: &str, mut fields: Value) {
        fields["kind"] = kind.into();
        fields["request_id"] = json!(self.request_id);
        if let Value::Object(line) = known(fields) {
            let _ = self.lines.send(line).await;
        }
    }
}

pub struct Program {
    lines: mpsc::Sender<Line>,
    writer: JoinHandle<()>,
    incoming: mpsc::Receiver<std::io::Result<Line>>,
    requests: JoinSet<()>,
    /// How to cancel each request, by its ID.
    running: HashMap<String, oneshot::Sender<()>>,
}

impl Program {
    /// Say that the program is ready, and start to read.
    pub async fn start() -> Result<Self, ProgramError> {
        let (lines, writer) = spawn_stdout_writer();
        let ready = Line::from_iter([("ready".into(), Value::Bool(true))]);
        let sent = lines.send(ready).await;
        sent.map_err(|_| ProgramError::WriterClosed)?;
        Ok(Self {
            lines,
            writer,
            incoming: spawn_stdin_reader(),
            requests: JoinSet::new(),
            running: HashMap::new(),
        })
    }

    /// For what belongs to no request.
    pub fn events(&self) -> Events {
        Events {
            request_id: None,
            lines: self.lines.clone(),
        }
    }

    /// The next message, or nothing when the input has ended.
    pub async fn next(&mut self) -> Result<Option<Line>, ProgramError> {
        loop {
            tokio::select! {
                () = self.lines.closed() => return Err(ProgramError::WriterClosed),
                // Nobody would hear the end of a request that panicked. When the program dies,
                // the library ends all of them.
                Some(ended) = self.requests.join_next() => ended?,
                line = self.incoming.recv() => return Ok(line.transpose()?),
            }
        }
    }

    /// Work on a request beside the others. Only a message cancels it: `cancelled` is also
    /// dropped when the program ends, and then nobody has cancelled anything.
    pub fn answer<Work>(
        &mut self,
        request_id: String,
        work: impl FnOnce(Events, oneshot::Receiver<()>) -> Work,
    ) where
        Work: Future<Output = ()> + Send + 'static,
    {
        let (cancel, cancelled) = oneshot::channel();
        self.running.retain(|_, cancel| !cancel.is_closed());
        self.running.insert(request_id.clone(), cancel);
        let events = Events {
            request_id: Some(request_id),
            lines: self.lines.clone(),
        };
        self.requests.spawn(work(events, cancelled));
    }

    pub fn cancel(&mut self, request_id: &str) {
        if let Some(cancel) = self.running.remove(request_id) {
            let _ = cancel.send(()); // An error means that it has ended.
        }
    }

    /// Do something beside the requests that nobody cancels.
    pub fn spawn(&mut self, work: impl Future<Output = ()> + Send + 'static) {
        self.requests.spawn(work);
    }

    pub async fn stop_requests(&mut self) {
        self.requests.shutdown().await;
    }

    /// What has been said still goes out, if somebody reads it. All `Events` have to be gone.
    pub async fn finish(mut self) {
        self.stop_requests().await;
        drop(self.lines);
        let _ = tokio::time::timeout(Duration::from_secs(2), self.writer).await;
    }
}

/// Write each queued body as one line. A failed write ends the task, which
/// closes the channel: senders observe that as a closed writer.
fn spawn_stdout_writer() -> (mpsc::Sender<Line>, JoinHandle<()>) {
    let (tx, mut rx) = mpsc::channel::<Line>(LINES_AHEAD);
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

/// Read the body of one `{ "from", "body" }` object per line. A line of another shape is
/// reported and skipped; a read failure ends input after it is passed on.
///
/// Its own thread, because the runtime can't end while tokio's stdin read is
/// blocked: a panic in the main task would leave the process running, silent.
fn spawn_stdin_reader() -> mpsc::Receiver<std::io::Result<Line>> {
    let (tx, rx) = mpsc::channel(LINES_AHEAD);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let next = match line {
                Ok(line) if line.trim().is_empty() => continue,
                Ok(line) => match body_of(&line) {
                    Some(body) => Ok(body),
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
    rx
}

fn body_of(line: &str) -> Option<Line> {
    let mut message = serde_json::from_str::<Value>(line).ok()?;
    message.get("from")?.as_str()?;
    match message.get_mut("body")?.take() {
        Value::Object(body) => Some(body),
        _ => None,
    }
}
