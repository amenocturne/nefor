//! basic-tools: file, image, and process operations over JSON lines.
//!
//! This plugin executes operations; it does not define model-facing tools.
//! The Lua tool definitions in `lua/libs/basic-tools` (wrapped around this
//! process by `libs.compositors.tools`) own names, descriptions, parameter
//! schemas, display contracts, argument validation, and gate advertisement.
//!
//! The plugin first writes `{"ready":true}`. Each request line is
//! `{ id, operation, args }`: an operation in `CAPABILITIES` runs, and
//! `capability.cancel` kills the process group of the running request `id`.
//! Each result line is `{ id, output }` or `{ id, error }`; process operations
//! also write `{ id, stream, text, skipped_bytes }` lines while running.

mod error;
#[cfg(test)]
mod tests;
mod tools;

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot, watch};

use crate::error::ToolError;
use crate::tools::{process, process_exec, run_capability, shell_script, CAPABILITIES};

const CHANNEL_CAP: usize = 256;

/// One JSON object, written or read as one line.
type Line = Map<String, Value>;

/// Keep cancel handles only for invocations backed by a killable process group.
type Cancels = Arc<Mutex<HashMap<String, oneshot::Sender<()>>>>;

const CANCEL_OPERATION: &str = "capability.cancel";

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let prepared_writes_only = parse_args();

    if let Err(e) = run(prepared_writes_only).await {
        tracing::error!(error = %e, "basic-tools exited with error");
        eprintln!("basic-tools: {e}");
        std::process::exit(1);
    }
    // Don't wait for file work still running on the runtime's blocking threads.
    std::process::exit(0);
}

/// Parse `--read-file-max-bytes` and configure the read_file cap.
fn parse_args() -> bool {
    use clap::{Arg, Command};
    let matches = Command::new("basic-tools")
        .arg(
            Arg::new("read-file-max-bytes")
                .long("read-file-max-bytes")
                .value_parser(clap::value_parser!(u64).range(1..))
                .required(true)
                .help("Composition-supplied maximum bytes returned by read_file."),
        )
        .arg(
            Arg::new("prepared-writes-only")
                .long("prepared-writes-only")
                .action(clap::ArgAction::SetTrue)
                .help("Disable the ordinary write_file capability; use private prepared writes."),
        )
        .get_matches();
    let max_read_bytes = *matches
        .get_one::<u64>("read-file-max-bytes")
        .expect("clap requires read-file-max-bytes");
    crate::tools::read_file::configure_max_bytes(max_read_bytes)
        .expect("read_file maximum configured once at startup");
    matches.get_flag("prepared-writes-only")
}

async fn run(prepared_writes_only: bool) -> io::Result<()> {
    let (out_tx, writer) = spawn_stdout_writer();
    let (in_tx, mut in_rx) = mpsc::channel::<io::Result<Line>>(CHANNEL_CAP);
    spawn_stdin_reader(in_tx);

    send_event(&out_tx, ready_line()).await?;
    tracing::info!(capabilities = CAPABILITIES.len(), "ready");

    let writes = prepared_writes_only.then(WritePreparations::default);
    let result = dispatch(&out_tx, &mut in_rx, writes).await;
    // Let the writer finish results queued before EOF before the process exits.
    drop(out_tx);
    let _ = writer.await;
    result
}

/// Write each queued object as one line. A failed write ends the task, which
/// closes the channel: senders observe that as a closed writer.
fn spawn_stdout_writer() -> (mpsc::Sender<Line>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = mpsc::channel::<Line>(CHANNEL_CAP);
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

/// Read one JSON object per line. A line that is not one is reported and
/// skipped; a read failure ends input after it is passed on.
///
/// Its own thread, because the runtime can't end while tokio's stdin read is
/// blocked: a panic in the main task would leave the process running, silent.
fn spawn_stdin_reader(tx: mpsc::Sender<io::Result<Line>>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let next = match line {
                Ok(line) if line.trim().is_empty() => continue,
                Ok(line) => match serde_json::from_str::<Line>(&line) {
                    Ok(request) => Ok(request),
                    Err(error) => {
                        tracing::warn!(%error, "ignoring a line that is not a JSON object");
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

#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::tools::write_preparations::WritePreparations;
// Even without a preparation backend, prepared-only mode must refuse direct writes.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
type WritePreparations = ();

async fn dispatch(
    out_tx: &mpsc::Sender<Line>,
    in_rx: &mut mpsc::Receiver<io::Result<Line>>,
    mut writes: Option<WritePreparations>,
) -> io::Result<()> {
    let cancels: Cancels = Arc::new(Mutex::new(HashMap::new()));
    let mut tasks = tokio::task::JoinSet::new();
    let (service, quitting) = watch::channel(());
    let termination = termination_signal();
    tokio::pin!(termination);
    let outcome = loop {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(writes) = &mut writes {
            writes.start_next();
        }
        tokio::select! {
            reply = async {
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                if let Some(writes) = &mut writes { return writes.next_reply().await; }
                std::future::pending::<io::Result<Option<Line>>>().await
            } => {
                match reply {
                    Ok(Some(reply)) => if let Err(error) = send_write_event(out_tx, reply).await { break Err(error); },
                    Ok(None) => {},
                    Err(error) => break Err(error),
                }
            }
            maybe = in_rx.recv() => {
                match maybe {
                    Some(Ok(request)) => {
                        let operation = request.get("operation").and_then(Value::as_str);
                        #[cfg(any(target_os = "macos", target_os = "linux"))]
                        if let Some(writes) = &mut writes {
                            if matches!(operation, Some("write.prepare" | "write.execute" | "write.discard")) {
                                if let Some(reply) = prepared_write_message(writes, request) {
                                    if let Err(error) = send_write_event(out_tx, reply).await { break Err(error); }
                                }
                                continue;
                            }
                        }
                        if operation == Some(CANCEL_OPERATION) {
                            handle_cancel(&cancels, &request);
                            continue;
                        }
                        if writes.is_some() && operation == Some(crate::tools::write_file::NAME) {
                            if let Some(id) = request.get("id").and_then(Value::as_str) {
                                if let Err(error) = send_write_event(out_tx, result_error_body(id, "write_file requires a prepared write")).await { break Err(error); }
                            }
                            continue;
                        }
                        let invocation = tool_invocation(out_tx, &request, &cancels);
                        if finishes_at_quit(&request) {
                            tasks.spawn(invocation);
                        } else {
                            let mut quitting = quitting.clone();
                            tasks.spawn(async move {
                                tokio::select! {
                                    _ = quitting.changed() => Ok(()),
                                    result = invocation => result,
                                }
                            });
                        }
                    }
                    Some(Err(error)) => break Err(error),
                    None => {
                        tracing::info!("stdin closed; exiting");
                        break Ok(());
                    }
                }
            }
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("ctrl-c; exiting");
                break Ok(());
            }
            _ = &mut termination => {
                tracing::info!("termination signal; cancelling active tools");
                break Ok(());
            }
            _ = out_tx.closed() => break Err(writer_closed()),
            joined = tasks.join_next(), if !tasks.is_empty() => {
                match joined {
                    Some(Ok(Ok(()))) => {}
                    Some(Ok(Err(error))) => break Err(error),
                    Some(Err(error)) => break Err(io::Error::other(error)),
                    None => {}
                }
            }
        }
    };
    // Ending the service drops queued work and pins, but a write that already
    // started finishes first. Missing results for dropped work are service
    // loss, not a refusal or a reason to run the call again.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Some(mut writes) = writes {
        match writes.finish_started_write().await {
            Ok(Some(reply)) => {
                if let Err(error) = send_write_event(out_tx, reply).await {
                    tracing::warn!(%error, "prepared write result undeliverable during quit");
                }
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "prepared write worker failed during quit"),
        }
    }
    drop(service);
    let cleanup = quit_and_wait(&cancels, tasks).await;
    outcome.and(cleanup)
}

async fn termination_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "failed to install termination signal handler");
                std::future::pending::<()>().await;
            }
        }
    }
    #[cfg(not(unix))]
    std::future::pending::<()>().await;
}

async fn quit_and_wait(
    cancels: &Cancels,
    mut tasks: tokio::task::JoinSet<io::Result<()>>,
) -> io::Result<()> {
    let pending = match cancels.lock() {
        Ok(mut registrations) => registrations.drain().map(|(_, tx)| tx).collect::<Vec<_>>(),
        Err(error) => {
            panic!("process cancellation registry poisoned during shutdown: {error}");
        }
    };
    // Unlike a requested cancellation, quit has no result recipient.
    drop(pending);
    // Let each invocation reap its group leader before main exits.
    let mut failure = None;
    while let Some(result) = tasks.join_next().await {
        let result = result.unwrap_or_else(|error| Err(io::Error::other(error)));
        if let Err(error) = result {
            tracing::error!(%error, "tool task failed during teardown");
            if failure.is_none() {
                failure = Some(error);
            }
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn writer_closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "stdout writer closed")
}

/// Handle a `capability.cancel` request (the Lua tool wrapper forwards the
/// gate's cancel for the in-flight invocation id). Fire the matching sender so
/// the running process task kills its process group and returns
/// [`ToolError::ProcessCancelled`]. No entry means the invocation already
/// finished (or was never a process capability) — a clean no-op.
fn handle_cancel(cancels: &Cancels, request: &Line) {
    let id = match request.get("id").and_then(Value::as_str) {
        Some(i) => i,
        None => return,
    };
    let taken = match cancels.lock() {
        Ok(mut registrations) => registrations.remove(id),
        Err(error) => {
            panic!("process cancellation registry poisoned: {error}");
        }
    };
    match taken {
        Some(tx) => {
            // Err means the task already completed and dropped its receiver —
            // nothing left to cancel.
            let _ = tx.send(());
            tracing::info!(id = %id, "capability.cancel: signalled in-flight process to terminate");
        }
        None => {
            tracing::info!(id = %id, "capability.cancel: no in-flight cancellable invocation; no-op");
        }
    }
}

// Process jobs are killed by group and reaped; a started write runs to the
// end so quitting never leaves a file half written. Reads are simply dropped.
fn finishes_at_quit(request: &Line) -> bool {
    is_process_invocation(request)
        || request.get("operation").and_then(Value::as_str) == Some(crate::tools::write_file::NAME)
}

fn is_process_invocation(request: &Line) -> bool {
    matches!(
        request.get("operation").and_then(Value::as_str),
        Some(process_exec::NAME | shell_script::NAME)
    )
}

fn tool_invocation(
    out_tx: &mpsc::Sender<Line>,
    request: &Line,
    cancels: &Cancels,
) -> impl std::future::Future<Output = io::Result<()>> + Send + 'static {
    let out_tx = out_tx.clone();
    let request = request.clone();
    let cancels = Arc::clone(cancels);
    // Register cancellation for either capability backed by an OS process.
    let id = request
        .get("id")
        .and_then(Value::as_str)
        .filter(|_| is_process_invocation(&request))
        .map(str::to_owned);
    let cancel_rx = match &id {
        Some(id) => {
            let (tx, rx) = oneshot::channel();
            match cancels.lock() {
                Ok(mut registrations) => {
                    registrations.insert(id.clone(), tx);
                    Some(rx)
                }
                Err(error) => {
                    panic!("process cancellation registry poisoned: {error}");
                }
            }
        }
        _ => None,
    };
    async move {
        let result = handle_invoke(&out_tx, &request, cancel_rx).await;
        // Clear the registration on completion so a late cancel is a no-op and
        // the map doesn't leak finished invocations.
        if let Some(id) = id {
            match cancels.lock() {
                Ok(mut registrations) => {
                    registrations.remove(&id);
                }
                Err(error) => panic!("process cancellation registry poisoned: {error}"),
            }
        }
        result
    }
}

async fn handle_invoke(
    out_tx: &mpsc::Sender<Line>,
    request: &Line,
    cancel: Option<oneshot::Receiver<()>>,
) -> io::Result<()> {
    // `id` is the caller's correlation token; without it there is nobody to
    // answer.
    let id = match request.get("id").and_then(Value::as_str) {
        Some(s) => s.to_owned(),
        None => {
            tracing::warn!("request missing required string field `id`; dropping");
            return Ok(());
        }
    };

    let name = match request
        .get("operation")
        .and_then(Value::as_str)
        .filter(|name| CAPABILITIES.contains(name))
    {
        Some(s) => s.to_owned(),
        None => {
            send_event(
                out_tx,
                result_error_body(
                    &id,
                    "request requires `operation` naming a basic-tools operation",
                ),
            )
            .await?;
            return Ok(());
        }
    };

    let args = request
        .get("args")
        .cloned()
        .unwrap_or(Value::Object(Map::new()));

    let cancelled = async {
        match cancel {
            Some(receiver) => receiver.await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(cancelled);
    let mut cancellation_seen = false;

    // Process capabilities share streaming and cancellation mechanics.
    let outcome = if name == process_exec::NAME || name == shell_script::NAME {
        let preview = Arc::new(process::LivePreview::default());
        let (finished_tx, finished_rx) = oneshot::channel();
        let mut forward = tokio::spawn(forward_preview(
            Arc::clone(&preview),
            out_tx.clone(),
            id.clone(),
            finished_rx,
        ));
        let (stop_tx, stop_rx) = oneshot::channel();
        let execution = async {
            let result = if name == process_exec::NAME {
                process_exec::run_cancellable_streaming(&args, Some(stop_rx), Some(preview)).await
            } else {
                shell_script::run_cancellable_streaming(&args, Some(stop_rx), Some(preview)).await
            };
            let _ = finished_tx.send(is_deadline_outcome(&result));
            result
        };
        tokio::pin!(execution);
        tokio::select! {
            result = &mut execution => {
                match join_publisher(&mut forward, &mut cancelled).await? {
                    Publication::Finished => result,
                    Publication::Quit => return Ok(()),
                }
            }
            published = &mut forward => {
                match publisher_result(published) {
                    Ok(()) => execution.await,
                    Err(error) => {
                        drop(stop_tx);
                        let _ = execution.await;
                        return Err(error);
                    }
                }
            }
            stop = &mut cancelled => {
                if stop.is_err() {
                    drop(stop_tx);
                    forward.abort();
                    let _ = execution.await;
                    return Ok(());
                }
                cancellation_seen = true;
                let _ = stop_tx.send(());
                let result = execution.await;
                publisher_result(forward.await)?;
                result
            }
            _ = out_tx.closed() => {
                drop(stop_tx);
                forward.abort();
                let _ = execution.await;
                return Err(writer_closed());
            }
        }
    } else {
        run_capability(&name, &args).await
    };
    tokio::select! {
        biased;
        result = publish_outcome(out_tx, &id, outcome) => result,
        stop = &mut cancelled, if !cancellation_seen => {
            stop.map_or(Ok(()), |()| Err(blocked_cancellation()))
        },
    }
}

fn blocked_cancellation() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "outbound delivery interrupted by cancellation; accepted work has unknown attribution",
    )
}

enum Publication {
    Finished,
    Quit,
}

async fn join_publisher<F: std::future::Future<Output = Result<(), oneshot::error::RecvError>>>(
    forward: &mut tokio::task::JoinHandle<io::Result<()>>,
    cancelled: &mut std::pin::Pin<&mut F>,
) -> io::Result<Publication> {
    tokio::select! {
        biased;
        result = &mut *forward => publisher_result(result).map(|()| Publication::Finished),
        stop = cancelled => {
            forward.abort();
            if stop.is_err() {
                return Ok(Publication::Quit);
            }
            match forward.await {
                Err(error) if error.is_cancelled() => Err(blocked_cancellation()),
                result => publisher_result(result).map(|()| Publication::Finished),
            }
        }
    }
}

async fn publish_outcome(
    out_tx: &mpsc::Sender<Line>,
    id: &str,
    outcome: Result<Value, ToolError>,
) -> io::Result<()> {
    let urgent = is_deadline_outcome(&outcome);
    let terminal = match outcome {
        Ok(output) => result_ok_body(id, output),
        Err(error) => result_error_body(id, &error.to_string()),
    };
    send_terminal(out_tx, terminal, urgent).await
}

fn publisher_result(result: Result<io::Result<()>, tokio::task::JoinError>) -> io::Result<()> {
    result.map_err(io::Error::other)?
}

/// Live output is a lossy preview; the authoritative output is the result
/// line. Flushing on a fixed cadence caps stream lines at one per stream per
/// interval, however fast the child writes.
const PREVIEW_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(200);

fn is_deadline_outcome(result: &Result<Value, ToolError>) -> bool {
    matches!(
        result,
        Err(ToolError::ProcessTimeout { .. } | ToolError::ProcessCancelled { .. })
    )
}

// A blocked reader must not make an invocation wait beyond its deadline.
async fn send_terminal(out: &mpsc::Sender<Line>, body: Line, urgent: bool) -> io::Result<()> {
    if urgent {
        tokio::time::timeout(std::time::Duration::ZERO, send_event(out, body))
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "outbound queue blocked at process deadline/cancellation",
                )
            })?
    } else {
        send_event(out, body).await
    }
}

fn decode_preview(decoder: &mut process::StreamDecoder, chunk: process::PreviewChunk) -> String {
    let mut text = String::new();
    if chunk.skipped_bytes > 0 {
        text.push_str(&decoder.discontinuity());
        text.push_str(&format!(
            "[... {} bytes skipped in live output ...]\n",
            chunk.skipped_bytes
        ));
    }
    text.push_str(&decoder.push(&chunk.bytes));
    text
}

async fn forward_preview(
    preview: Arc<process::LivePreview>,
    out_tx: mpsc::Sender<Line>,
    id: String,
    mut finished: oneshot::Receiver<bool>,
) -> io::Result<()> {
    let mut ticks = tokio::time::interval(PREVIEW_FLUSH_INTERVAL);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut decoders = [
        process::StreamDecoder::default(),
        process::StreamDecoder::default(),
    ];
    let mut done = false;
    let mut urgent = false;
    loop {
        if !done {
            tokio::select! {
                _ = ticks.tick() => {},
                result = &mut finished => { done = true; urgent = result.unwrap_or(true); },
                _ = out_tx.closed() => return Err(writer_closed()),
            }
        }
        let mut rows = Vec::new();
        for chunk in preview.take() {
            let (index, stream, chunk) = match chunk {
                process::StreamChunk::Stdout(chunk) => (0, "stdout", chunk),
                process::StreamChunk::Stderr(chunk) => (1, "stderr", chunk),
            };
            let skipped = chunk.skipped_bytes;
            let text = decode_preview(&mut decoders[index], chunk);
            if !text.is_empty() || skipped > 0 {
                let mut row = stream_body(&id, stream, &text);
                row.insert("skipped_bytes".into(), Value::from(skipped));
                rows.push(row);
            }
        }
        if done {
            for (decoder, stream) in decoders.iter_mut().zip(["stdout", "stderr"]) {
                let suffix = decoder.finish();
                if !suffix.is_empty() {
                    let mut row = stream_body(&id, stream, &suffix);
                    row.insert("skipped_bytes".into(), Value::from(0));
                    rows.push(row);
                }
            }
        }
        for row in rows {
            if done {
                send_terminal(&out_tx, row, urgent).await?;
            } else {
                let sending = send_event(&out_tx, row.clone());
                tokio::pin!(sending);
                tokio::select! {
                    biased;
                    result = &mut sending => result?,
                    result = &mut finished => {
                        done = true;
                        urgent = result.unwrap_or(true);
                        // The interrupted send has not enqueued this row.
                        send_terminal(&out_tx, row, urgent).await?;
                    }
                }
            }
        }
        if done {
            // Completion may have arrived during a send. Drain once more so
            // bytes captured after the previous take precede the terminal.
            for chunk in preview.take() {
                let (index, stream, chunk) = match chunk {
                    process::StreamChunk::Stdout(chunk) => (0, "stdout", chunk),
                    process::StreamChunk::Stderr(chunk) => (1, "stderr", chunk),
                };
                let skipped = chunk.skipped_bytes;
                let text = decode_preview(&mut decoders[index], chunk);
                let mut row = stream_body(&id, stream, &text);
                row.insert("skipped_bytes".into(), Value::from(skipped));
                send_terminal(&out_tx, row, urgent).await?;
            }
            for (decoder, stream) in decoders.iter_mut().zip(["stdout", "stderr"]) {
                let suffix = decoder.finish();
                if !suffix.is_empty() {
                    let mut row = stream_body(&id, stream, &suffix);
                    row.insert("skipped_bytes".into(), Value::from(0));
                    send_terminal(&out_tx, row, urgent).await?;
                }
            }
            return Ok(());
        }
    }
}

fn ready_line() -> Line {
    Line::from_iter([("ready".into(), Value::Bool(true))])
}

fn stream_body(id: &str, stream: &str, text: &str) -> Line {
    let mut m = Map::new();
    m.insert("id".into(), Value::String(id.to_owned()));
    m.insert("stream".into(), Value::String(stream.to_owned()));
    m.insert("text".into(), Value::String(text.to_owned()));
    m
}

fn result_ok_body(id: &str, output: Value) -> Line {
    let mut m = Map::new();
    m.insert("id".into(), Value::String(id.to_owned()));
    m.insert("output".into(), output);
    m
}

fn result_error_body(id: &str, message: &str) -> Line {
    let mut m = Map::new();
    m.insert("id".into(), Value::String(id.to_owned()));
    m.insert("error".into(), Value::String(message.to_owned()));
    m
}

async fn send_event(out_tx: &mpsc::Sender<Line>, body: Line) -> io::Result<()> {
    out_tx.send(body).await.map_err(|_| writer_closed())
}

async fn send_write_event(out: &mpsc::Sender<Line>, body: Line) -> io::Result<()> {
    // Never let a stalled writer block discard or teardown indefinitely. A
    // private reply we cannot enqueue ends the service, just like writer loss.
    tokio::time::timeout(std::time::Duration::ZERO, send_event(out, body))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "outbound queue blocked during prepared write delivery",
            )
        })?
}

// The owning actor's prepared-write exchange: `write.prepare { id, cwd, args }`
// answers `{ id, output: { handle, resolved } }`, `write.execute { id, handle,
// args }` answers the write's result, and `write.discard { id }` answers nothing.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn prepared_write_message(
    writes: &mut crate::tools::write_preparations::WritePreparations,
    mut request: Line,
) -> Option<Line> {
    use crate::tools::write_preparations::reply;
    let id = request.remove("id")?;
    let id = id.as_str()?;
    match request.get("operation").and_then(Value::as_str) {
        Some("write.prepare") => writes
            .prepare(id, &request)
            .err()
            .map(|error| reply(id, Err(error))),
        Some("write.execute") => {
            let args = request.remove("args");
            let handle = request.get("handle").and_then(Value::as_str);
            tracing::debug!(target: "basic_tools::invocation", id, "prepared write execute received");
            writes
                .accept(id, args, handle)
                .err()
                .map(|error| reply(id, Err(error)))
        }
        _ => {
            writes.discard(id);
            None
        }
    }
}
