// One process serves one service. Its only caller is lua/openai/init.lua, which starts it.
//
// It reads `{ from, body }` lines, where the kind of the body is `completion.request`,
// `completion.cancel`, `models.list` or `key.set`. What it writes about a request or a list
// has its `request_id`. The last thing about a request is `completed`, `failed` or
// `cancelled`; a list is answered with `models.listed` or `models.failed`.

mod answer;
mod config;
mod models;
mod reasoning;
mod request;
mod retry;
mod service;

use std::collections::HashMap;
use std::error::Error;
use std::time::{Duration, Instant};

use clap::Parser;
use nefor_provider_toolkit::transport::{
    ready_line, send_line, spawn_stdin_reader, spawn_stdout_writer, Incoming, Line, TransportError,
};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use answer::Answer;
use config::Config;
use service::{Failure, Service};

/// How many lines wait for the reader before the answers do.
const LINES_AHEAD: usize = 256;

/// Writes what comes of one request.
struct Events {
    request_id: String,
    lines: mpsc::Sender<Line>,
}

impl Events {
    /// `fields` is an object; those that are null are left out. Nothing is reported when
    /// the output has closed, because `serve` ends the program then.
    async fn send(&self, kind: &str, mut fields: Value) {
        let mut line = Line::from_iter([
            ("kind".into(), kind.into()),
            ("request_id".into(), self.request_id.clone().into()),
        ]);
        if let Value::Object(fields) = &mut fields {
            fields.retain(|_, value| !value.is_null());
            line.append(fields);
        }
        let _ = send_line(&self.lines, line).await;
    }
}

#[tokio::main]
async fn main() {
    // Silent while all is well.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    if let Err(error) = run(Config::parse()).await {
        eprintln!("openai-provider: {error}");
        std::process::exit(1);
    }
    // A DNS lookup can still block one of the runtime's threads; don't wait.
    std::process::exit(0);
}

async fn run(config: Config) -> Result<(), Box<dyn Error>> {
    let service = Service::new(config)?;
    let (lines, writer) = spawn_stdout_writer(LINES_AHEAD);
    let mut requests = JoinSet::new();
    let result = serve(service, &lines, &mut requests).await;
    requests.shutdown().await;
    drop(lines);
    // What has been said still goes out, if somebody reads it.
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    result
}

/// Until the input ends.
async fn serve(
    mut service: Service,
    lines: &mpsc::Sender<Line>,
    requests: &mut JoinSet<()>,
) -> Result<(), Box<dyn Error>> {
    let (input, mut incoming) = mpsc::channel(LINES_AHEAD);
    spawn_stdin_reader(input);
    send_line(lines, ready_line()).await?;

    // How to cancel each request, by its ID.
    let mut running: HashMap<String, oneshot::Sender<()>> = HashMap::new();
    loop {
        let body = tokio::select! {
            () = lines.closed() => return Err(TransportError::WriterClosed.into()),
            // Nobody would hear the end of a request that panicked. When the program dies,
            // the library ends all of them.
            Some(ended) = requests.join_next() => {
                ended?;
                continue;
            }
            line = incoming.recv() => match line {
                Some(line) => { let Incoming { body, .. } = line?; body }
                None => return Ok(()),
            },
        };
        let text = |name| body.get(name).and_then(Value::as_str).unwrap_or_default();
        let request_id = text("request_id").to_owned();
        let events = Events {
            request_id: request_id.clone(),
            lines: lines.clone(),
        };
        match text("kind") {
            "completion.request" => {
                let (cancel, cancelled) = oneshot::channel();
                running.retain(|_, cancel| !cancel.is_closed());
                running.insert(request_id, cancel);
                requests.spawn(complete(service.clone(), body, events, cancelled));
            }
            "completion.cancel" => {
                if let Some(cancel) = running.remove(&request_id) {
                    let _ = cancel.send(()); // An error means that it has ended.
                }
            }
            "models.list" => {
                let service = service.clone();
                requests.spawn(async move {
                    match service.models().await {
                        Ok(list) => events.send("models.listed", list).await,
                        Err(error) => events.send("models.failed", error).await,
                    }
                });
            }
            // Not an argument of the program, where everybody on the machine could read it.
            "key.set" => service.key = Some(text("key").to_owned()).filter(|key| !key.is_empty()),
            other => tracing::warn!(kind = other, "ignoring an unknown message"),
        }
    }
}

async fn complete(
    service: Service,
    request: Line,
    events: Events,
    cancelled: oneshot::Receiver<()>,
) {
    let started = Instant::now();
    let model = request.get("model").cloned().unwrap_or_default();
    let mut answer = Answer::default();
    let result = tokio::select! {
        biased;
        // Not when `serve` has ended: then nobody has cancelled it.
        Ok(()) = cancelled => None,
        result = service.ask(request, &mut answer, &events) => Some(result),
    };
    let duration_ms = started.elapsed().as_millis() as u64;

    if let Some(Err(failure)) = result {
        let Failure { message, retry, .. } = failure;
        let failed =
            json!({"message": message, "model": model, "duration_ms": duration_ms, "retry": retry});
        return events.send("failed", failed).await;
    }
    // Also after a cancel, because it has to be paid for.
    if let Some(usage) = answer.usage {
        let used = json!({"usage": usage, "model": model, "duration_ms": duration_ms, "completion_id": answer.id});
        events.send("usage", used).await;
    }
    if result.is_none() {
        return events.send("cancelled", json!({})).await;
    }
    for call in answer.tool_calls.into_values() {
        let arguments = serde_json::from_str(&call.arguments);
        let arguments: Value = arguments.unwrap_or_else(|_| call.arguments.into());
        let wanted = json!({"id": call.id, "name": call.name, "arguments": arguments});
        events.send("tool_call", wanted).await;
    }
    let completed = json!({
        "text": answer.text, "reasoning": answer.reasoning.text, "finish_reason": answer.finish_reason,
        "model": model, "duration_ms": duration_ms,
        "provider_context": answer.reasoning.context(&service.config, &model),
        "completion_id": answer.id,
    });
    events.send("completed", completed).await;
}
