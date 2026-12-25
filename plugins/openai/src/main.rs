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

use std::error::Error;
use std::time::Instant;

use clap::Parser;
use nefor_provider_toolkit::program::{exit, start_logging, Events, Line, Program, ProgramError};
use nefor_provider_toolkit::refusal::refused_by_model;
use serde_json::{json, Value};
use tokio::sync::oneshot;

use answer::Answer;
use config::Config;
use service::Service;

#[tokio::main]
async fn main() {
    start_logging();
    exit("openai-provider", run(Config::parse()).await);
}

async fn run(config: Config) -> Result<(), Box<dyn Error>> {
    let service = Service::new(config)?;
    let mut program = Program::start().await?;
    let result = serve(service, &mut program).await;
    program.finish().await;
    Ok(result?)
}

/// Until the input ends.
async fn serve(mut service: Service, program: &mut Program) -> Result<(), ProgramError> {
    while let Some(body) = program.next().await? {
        let text = |name| body.get(name).and_then(Value::as_str).unwrap_or_default();
        let request_id = text("request_id").to_owned();
        match text("kind") {
            "completion.request" => {
                let service = service.clone();
                program.answer(request_id, |events, cancelled| {
                    complete(service, body, events, cancelled)
                });
            }
            "completion.cancel" => program.cancel(&request_id),
            "models.list" => {
                let service = service.clone();
                program.answer(request_id, |events, _| list_models(service, events));
            }
            // Not an argument of the program, where everybody on the machine could read it.
            "key.set" => service.key = Some(text("key").to_owned()).filter(|key| !key.is_empty()),
            other => tracing::warn!(kind = other, "ignoring an unknown message"),
        }
    }
    Ok(())
}

async fn list_models(service: Service, events: Events) {
    match service.models().await {
        Ok(list) => events.send("models.listed", list).await,
        Err(error) => events.send("models.failed", error).await,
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
        // Not when the program ends: then nobody has cancelled it.
        Ok(()) = cancelled => None,
        result = service.ask(request, &mut answer, &events) => Some(result),
    };
    let duration_ms = started.elapsed().as_millis() as u64;

    if let Some(Err(failure)) = result {
        let code = failure
            .status
            .and_then(|status| refused_by_model(status, &failure.message));
        let failed = json!({"message": failure.message, "code": code, "model": model,
            "duration_ms": duration_ms, "retry": failure.retry,
            "passing": failure.broken.map(|_| true)});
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
