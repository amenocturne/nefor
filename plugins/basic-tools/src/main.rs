//! Reads and writes files, reads images and runs commands for whoever writes requests to its
//! input. The README describes the lines.

mod command;
mod error;
mod image;
mod output;
mod prepared_target;
mod prepared_writes;
mod read;
mod write;

use std::collections::HashMap;
use std::fmt::Display;
use std::io::{self, Write};

use clap::Parser;
use command::Command;
use serde_json::{json, Map, Value};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

/// One JSON object, read or written as one line.
type Line = Map<String, Value>;
type Lines = mpsc::UnboundedSender<Line>;

#[derive(Parser)]
#[command(name = "basic-tools")]
struct Options {
    #[command(flatten)]
    limits: Limits,
    /// Refuse write_file: a write takes write.prepare and write.execute
    #[arg(long)]
    prepared_writes_only: bool,
}

/// All of them have to be given: how much is too much is for whoever starts the program.
#[derive(Clone, Copy, clap::Args)]
struct Limits {
    /// The most bytes that one read_file gives
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    read_file_max_bytes: u64,
    /// The largest file that write_file replaces a part of. It is held in memory for that
    #[arg(long)]
    edit_file_max_bytes: u64,
    /// The largest picture that read_image opens. It is held in memory
    #[arg(long)]
    image_file_max_bytes: u64,
    /// A larger picture is made smaller, until it has at most so many bytes
    #[arg(long)]
    sent_image_max_bytes: usize,
    /// The most bytes of each output stream of a command that its result has
    #[arg(long)]
    command_output_max_bytes: usize,
}

/// A request that somebody waits for.
struct Call {
    id: String,
    lines: Lines,
}

impl Call {
    fn answer(&self, result: Result<Value, impl Display>) {
        let (field, value) = match result {
            Ok(output) => ("output", output),
            Err(error) => ("error", error.to_string().into()),
        };
        self.write([(field, value)]);
    }

    /// What a command prints while it runs. `skipped` bytes were left out before `text`.
    fn stream(&self, name: &str, text: String, skipped: u64) {
        self.write([
            ("stream", name.into()),
            ("text", text.into()),
            ("skipped_bytes", skipped.into()),
        ]);
    }

    /// Reports nothing when the output has closed, because `serve` ends the program then.
    fn write<const N: usize>(&self, fields: [(&str, Value); N]) {
        let id = [("id", Value::from(self.id.as_str()))];
        let fields = id.into_iter().chain(fields);
        let line = fields.map(|(name, value)| (name.to_owned(), value));
        let _ = self.lines.send(line.collect());
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    if let Err(error) = run(Options::parse()).await {
        eprintln!("basic-tools: {error}");
        std::process::exit(1);
    }
    // A thread can still read a file; don't wait for it.
    std::process::exit(0);
}

async fn run(options: Options) -> io::Result<()> {
    let (lines, queued) = mpsc::unbounded_channel();
    let writer = tokio::task::spawn_blocking(|| write_lines(queued));
    let mut effects = JoinSet::new();
    let mut result = serve(&options, &lines, &mut effects).await;
    while let Some(ended) = effects.join_next().await {
        result = result.and(ended.map_err(io::Error::other));
    }
    // What has been said still goes out.
    drop(lines);
    let _ = writer.await;
    result
}

/// Until the input ends or a signal comes. Dropping what this holds makes all in `effects` end:
/// commands are killed, and a write that has begun is finished, so that no file is left half
/// written.
async fn serve(options: &Options, lines: &Lines, effects: &mut JoinSet<()>) -> io::Result<()> {
    let mut requests = spawn_reader();
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let limits = options.limits;
    let prepared_writes = options.prepared_writes_only.then(|| {
        let (queue, queued) = mpsc::unbounded_channel();
        effects.spawn_blocking(move || prepared_writes::serve(queued, limits.edit_file_max_bytes));
        queue
    });
    // Nothing is lost when these are dropped.
    let mut reads = JoinSet::new();
    // By ID. Sending cancels the command; dropping kills it without an answer.
    let mut commands: HashMap<String, oneshot::Sender<()>> = HashMap::new();
    let _ = lines.send(Line::from_iter([("ready".into(), true.into())]));

    loop {
        let request = tokio::select! {
            request = requests.recv() => match request {
                Some(request) => request?,
                None => return Ok(()),
            },
            // Nobody would hear the end of a call that panicked.
            Some(ended) = effects.join_next() => { ended.map_err(io::Error::other)?; continue; }
            Some(ended) = reads.join_next() => { ended.map_err(io::Error::other)?; continue; }
            () = lines.closed() => return Err(io::Error::new(io::ErrorKind::BrokenPipe, "stdout closed")),
            _ = interrupt.recv() => return Ok(()),
            _ = terminate.recv() => return Ok(()),
        };
        let text = |name| request.get(name).and_then(Value::as_str);
        let Some(id) = text("id") else {
            tracing::warn!("ignoring a request without a string `id`");
            continue;
        };
        let call = Call {
            id: id.to_owned(),
            lines: lines.clone(),
        };
        let args = request.get("args").cloned().unwrap_or_else(|| json!({}));
        match (text("operation"), &prepared_writes) {
            (Some("read_file"), _) => {
                reads.spawn(answer(call, move || {
                    read::read_file(&args, limits.read_file_max_bytes)
                }));
            }
            (Some("read_image"), _) => {
                reads.spawn(answer(call, move || image::read_image(&args, &limits)));
            }
            (Some("write_file"), None) => {
                effects.spawn(answer(call, move || {
                    write::write_file(&args, limits.edit_file_max_bytes)
                }));
            }
            (Some("write_file"), Some(_)) => {
                call.answer(Err("write_file requires a prepared write"));
            }
            (Some("write.prepare" | "write.execute" | "write.discard"), Some(queue)) => {
                // It ends only by a panic, which is noticed above.
                let _ = queue.send((call, request));
            }
            (Some(operation @ ("process.exec" | "shell.script")), _) => {
                let command = match operation {
                    "process.exec" => Command::program(&args),
                    _ => Command::script(&args),
                };
                match command {
                    Ok(command) => {
                        let (cancel, cancelled) = oneshot::channel();
                        commands.retain(|_, cancel| !cancel.is_closed());
                        commands.insert(id.to_owned(), cancel);
                        let most = limits.command_output_max_bytes;
                        effects.spawn(command.run(call, cancelled, most));
                    }
                    Err(error) => call.answer(Err(error)),
                }
            }
            (Some("capability.cancel"), _) => {
                if let Some(cancel) = commands.remove(id) {
                    let _ = cancel.send(());
                }
            }
            _ => call.answer(Err(
                "request requires `operation` naming a basic-tools operation",
            )),
        }
    }
}

/// Files are read and written by a thread that waits for them.
async fn answer(
    call: Call,
    work: impl FnOnce() -> Result<Value, error::ToolError> + Send + 'static,
) {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => call.answer(result),
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

/// Its own thread, because the runtime can't end while tokio's stdin read is blocked: a panic
/// in the main task would leave the process running, silent.
fn spawn_reader() -> mpsc::UnboundedReceiver<io::Result<Line>> {
    let (queue, requests) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in io::stdin().lines() {
            let request = match line {
                Ok(line) if line.trim().is_empty() => continue,
                Ok(line) => match serde_json::from_str(&line) {
                    Ok(request) => Ok(request),
                    Err(error) => {
                        tracing::warn!(%error, "ignoring a line that is not a JSON object");
                        continue;
                    }
                },
                Err(error) => Err(error),
            };
            let failed = request.is_err();
            if queue.send(request).is_err() || failed {
                return;
            }
        }
    });
    requests
}

/// Returning closes the queue, which `serve` notices.
fn write_lines(mut queued: mpsc::UnboundedReceiver<Line>) {
    let mut stdout = io::stdout().lock();
    while let Some(line) = queued.blocking_recv() {
        if let Err(error) = writeln!(stdout, "{}", Value::Object(line)) {
            tracing::error!(%error, "stdout write failed");
            return;
        }
    }
}
