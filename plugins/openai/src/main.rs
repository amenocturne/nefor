// One process serves one configured OpenAI-compatible endpoint. Its only caller is
// lua/openai/init.lua, which starts it.
//
// It reads `{ from, body }` lines, where the kind of the body is `completion.request`,
// `completion.cancel`, `models.list` or `key.set`. It answers a request with bodies that have
// its `request_id`: what comes of it, and at last one that is `completed`, `failed` or
// `cancelled`. It answers `models.list` with `models.listed` or `models.failed`.

mod error;
mod publisher;
use nefor_provider_toolkit::transport;
use publisher::{Publisher, ADMISSION_FAILURE};
use transport::{
    ready_line, send_line, spawn_stdin_reader, spawn_stdout_writer, Incoming, Line, TransportError,
};

use std::sync::Arc;
use std::time::{Duration, Instant};

const CHANNEL_CAP: usize = 256;
use clap::Parser;
use openai_provider::config::Config;
use openai_provider::openai::{
    Message, ModelInfo, ReasoningContinuation, ToolCall, REASONING_CONTEXT_FORMAT,
};
use openai_provider::state::CompletionRuns;
use openai_provider::stream::{
    list_models, run_chat_stream_with_retry_progress_and_format_and_additions, ReasoningEvent,
    StreamError, StreamOutcome,
};
use serde_json::{Map, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use self::error::LlmError;

#[tokio::main]
async fn main() {
    // Silent while all is well. The wire trace is switched on by its own variable.
    let quiet = "warn,openai_provider::wire=info";
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(quiet)),
        )
        .init();

    if let Err(e) = run().await {
        tracing::error!(error = %e, "openai-provider exited with error");
        eprintln!("openai-provider: {e}");
        std::process::exit(1);
    }
    // A DNS lookup can still block one of the runtime's threads; don't wait.
    std::process::exit(0);
}

async fn run() -> Result<(), LlmError> {
    let config = Config::parse();
    let (client_builder, roots) = nefor_provider_toolkit::http::client_builder()?;
    tracing::info!(
        native_roots = roots.loaded,
        rejected_native_roots = roots.rejected,
        "provider HTTPS trust initialized"
    );
    let client = client_builder
        .connect_timeout(Duration::from_secs(10))
        .build()?;

    let (out_tx, mut writer_handle) = spawn_stdout_writer(CHANNEL_CAP);
    let (in_tx, mut in_rx) = mpsc::channel::<std::io::Result<Incoming>>(CHANNEL_CAP);
    spawn_stdin_reader(in_tx);

    send_line(&out_tx, ready_line()).await?;
    tracing::info!(base_url = %config.base_url, "ready");

    let completions = Arc::new(CompletionRuns::new());

    let tasks = Arc::new(publisher::Tasks::default());
    let result = publisher::TASKS
        .scope(tasks.clone(), async {
            tokio::select! {
                result = tasks.monitor() => result,
                _ = out_tx.closed() => Err(TransportError::WriterClosed.into()),
                result = run_dispatch_loop(
                    &completions,
                    &config,
                    &client,
                    &out_tx,
                    &mut in_rx,
                ) => result,
            }
        })
        .await;
    let cleanup = tasks.shutdown().await;
    drop(in_rx);
    drop(out_tx);
    let drained = match tokio::time::timeout(Duration::from_secs(2), &mut writer_handle).await {
        Ok(result) => result.map_err(|error| LlmError::Task(error.to_string())),
        Err(_) => {
            writer_handle.abort();
            let _ = writer_handle.await;
            Err(TransportError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "stdout teardown timed out",
            ))
            .into())
        }
    };
    result?;
    cleanup?;
    drained?;
    Ok(())
}

async fn run_dispatch_loop(
    completions: &Arc<CompletionRuns>,
    config: &Config,
    client: &reqwest::Client,
    out_tx: &mpsc::Sender<Line>,
    in_rx: &mut mpsc::Receiver<std::io::Result<Incoming>>,
) -> Result<(), LlmError> {
    let mut key = None;
    loop {
        tokio::select! {
            _ = out_tx.closed() => return Err(TransportError::WriterClosed.into()),
            maybe = in_rx.recv() => {
                match maybe {
                    Some(Ok(Incoming { body, .. })) => {
                        dispatch(completions, &mut key, config, client, out_tx, &body).await?;
                    }
                    Some(Err(e)) => return Err(TransportError::from(e).into()),
                    None => {
                        tracing::info!("stdin closed; exiting");
                        return Ok(());
                    }
                }
            }
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("ctrl-c; exiting");
                return Ok(());
            }
        }
    }
}

async fn dispatch(
    completions: &Arc<CompletionRuns>,
    key: &mut Option<String>,
    config: &Config,
    client: &reqwest::Client,
    out_tx: &mpsc::Sender<Line>,
    body: &Map<String, Value>,
) -> Result<(), LlmError> {
    let field = |name| body.get(name).and_then(Value::as_str);
    match field("kind") {
        Some("completion.request") => {
            dispatch_completion_request(completions, key.clone(), config, client, out_tx, body)
                .await?;
        }
        Some("completion.cancel") => {
            if let Some(request_id) = field("request_id") {
                completions.cancel(request_id).await;
            }
        }
        // Not an argument of the process, where everybody could read it.
        Some("key.set") => {
            *key = field("key")
                .filter(|key| !key.is_empty())
                .map(str::to_owned);
        }
        Some("models.list") => {
            let listed = list_models(
                client,
                &config.base_url,
                key.as_deref(),
                &config.auth_header,
            )
            .await;
            let answer = match listed {
                Ok(models) => models_listed_body(&models),
                Err(error) => models_failed_body(&error),
            };
            send_line(out_tx, answer).await?;
        }
        other => tracing::warn!(kind = ?other, "ignoring an unknown message"),
    }
    Ok(())
}

async fn dispatch_completion_request(
    completions: &Arc<CompletionRuns>,
    key: Option<String>,
    config: &Config,
    client: &reqwest::Client,
    out_tx: &mpsc::Sender<Line>,
    body: &Map<String, Value>,
) -> Result<(), LlmError> {
    let Some(request_id) = body
        .get("request_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
    else {
        send_line(
            out_tx,
            completion_error_body("", "completion.request missing `request_id`"),
        )
        .await?;
        return Ok(());
    };

    let requested_model = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .map(str::to_owned);
    let messages = match body.get("messages").and_then(Value::as_array) {
        Some(items) => {
            let mut messages = Vec::with_capacity(items.len());
            for item in items {
                match parse_provider_message(
                    Some(item),
                    &config.provider_name,
                    &config.base_url,
                    requested_model.as_deref(),
                ) {
                    Ok(parsed) if parsed.tool_call_failures.is_empty() => {
                        messages.push(parsed.message)
                    }
                    Ok(parsed) => {
                        for failure in parsed.tool_call_failures {
                            tracing::debug!(tool_call_id = ?failure.id, error = %failure.error, "invalid tool call in completion history");
                        }
                        send_line(
                            out_tx,
                            completion_error_body(
                                &request_id,
                                "invalid tool call in completion history",
                            ),
                        )
                        .await?;
                        return Ok(());
                    }
                    Err(message) => {
                        send_line(out_tx, completion_error_body(&request_id, &message)).await?;
                        return Ok(());
                    }
                }
            }
            messages
        }
        None => {
            send_line(
                out_tx,
                completion_error_body(&request_id, "completion.request missing `messages`"),
            )
            .await?;
            return Ok(());
        }
    };
    if !completion_request_has_model_input(&messages) {
        send_line(
            out_tx,
            completion_error_body(
                &request_id,
                "completion request needs at least one non-empty user message or tool result",
            ),
        )
        .await?;
        return Ok(());
    }

    let run = match completions.begin(request_id.clone()).await {
        Ok(run) => run,
        Err(message) => {
            send_line(out_tx, completion_error_body(&request_id, &message)).await?;
            return Ok(());
        }
    };
    let cancel = run.cancellation_token();
    let Some(model) = requested_model else {
        completions.finish(&request_id, &run).await;
        send_line(
            out_tx,
            completion_error_body(&request_id, "no model configured"),
        )
        .await?;
        return Ok(());
    };
    let reasoning_effort = body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let response_format = body.get("output_schema").map(|schema| {
        serde_json::json!({
            "type": "json_schema",
            "json_schema": {"name": "mag_output", "strict": true, "schema": schema},
        })
    });
    let tools = body
        .get("tools")
        .and_then(Value::as_array)
        .filter(|tools| !tools.is_empty())
        .map(|tools| {
            let native = |tool| serde_json::json!({"type": "function", "function": tool});
            tools.iter().map(native).collect::<Vec<_>>()
        });
    let request_additions = match body.get("request_additions") {
        Some(Value::Object(additions)) => Some(additions.clone()),
        Some(_) => {
            completions.finish(&request_id, &run).await;
            send_line(
                out_tx,
                completion_error_body(
                    &request_id,
                    "completion.request `request_additions` must be an object",
                ),
            )
            .await?;
            return Ok(());
        }
        None => None,
    };

    let completions = Arc::clone(completions);
    let config = config.clone();
    let client = client.clone();
    let out_tx = out_tx.clone();
    let stop = publisher::shutdown_token();
    publisher::spawn(async move {
        let wire = out_tx;
        let (out_tx, rx) = Publisher::for_invocation(CHANNEL_CAP, &cancel, &cancel);
        let work = async {
            let started = Instant::now();
            let tools_supported = completions.model_supports_tools(&model).await;
            let attempted_tools = tools_supported && tools.is_some();
            let mut result = run_completion_attempt(
                &client,
                &config,
                key.as_deref(),
                &model,
                &messages,
                if tools_supported {
                    tools.as_deref()
                } else {
                    None
                },
                reasoning_effort.as_deref(),
                response_format.as_ref(),
                request_additions.as_ref(),
                out_tx.cancellation_token(),
                &out_tx,
                &request_id,
            )
            .await;

            if attempted_tools
                && matches!(result, Err(StreamError::ToolsUnsupported { .. }))
                && !cancel.is_cancelled()
            {
                completions.mark_model_tools_unsupported(&model).await;
                result = run_completion_attempt(
                    &client,
                    &config,
                    key.as_deref(),
                    &model,
                    &messages,
                    None,
                    reasoning_effort.as_deref(),
                    response_format.as_ref(),
                    request_additions.as_ref(),
                    out_tx.cancellation_token(),
                    &out_tx,
                    &request_id,
                )
                .await;
            }

            let cancelled = cancel.is_cancelled();
            if cancelled && !matches!(&result, Ok(outcome) if outcome.usage.is_some()) {
                return;
            }
            let elapsed_ms = started.elapsed().as_millis() as u64;
            match result {
                Ok(outcome) => {
                    if let Some(usage) = outcome.usage.clone() {
                        let mut fields = vec![
                            ("usage", usage.into_body_value()),
                            ("model", Value::String(model.clone())),
                            ("duration_ms", Value::Number(elapsed_ms.into())),
                        ];
                        if let Some(completion_id) = &outcome.completion_id {
                            fields.push(("completion_id", Value::String(completion_id.clone())));
                        }
                        let _ = out_tx
                            .send(completion_event_body_from_iter(
                                &request_id,
                                "usage",
                                fields,
                            ))
                            .await;
                    }
                    if cancelled {
                        return;
                    }
                    for call in &outcome.tool_calls {
                        let arguments = serde_json::from_str(&call.function.arguments)
                            .unwrap_or_else(|_| Value::String(call.function.arguments.clone()));
                        let _ = out_tx
                            .send(completion_event_body(
                                &request_id,
                                "tool_call",
                                [
                                    ("id", Value::String(call.id.clone())),
                                    ("name", Value::String(call.function.name.clone())),
                                    ("arguments", arguments),
                                ],
                            ))
                            .await;
                    }
                    let provider_context = reasoning_provider_context(
                        &config,
                        &model,
                        outcome.reasoning_continuation.as_ref(),
                    );
                    let mut fields = vec![
                        ("text", Value::String(outcome.full_text)),
                        ("reasoning", Value::String(outcome.reasoning_text)),
                        (
                            "finish_reason",
                            outcome
                                .finish_reason
                                .map(Value::String)
                                .unwrap_or(Value::Null),
                        ),
                        ("model", Value::String(model.clone())),
                        ("duration_ms", Value::Number(elapsed_ms.into())),
                    ];
                    if let Some(provider_context) = provider_context {
                        fields.push(("provider_context", provider_context));
                    }
                    if let Some(completion_id) = outcome.completion_id {
                        fields.push(("completion_id", Value::String(completion_id)));
                    }
                    let _ = out_tx
                        .send(completion_event_body_from_iter(
                            &request_id,
                            "completed",
                            fields,
                        ))
                        .await;
                }
                Err(error) => {
                    let mut body = completion_event_body(
                        &request_id,
                        "failed",
                        [
                            ("message", Value::String(error.to_string())),
                            ("model", Value::String(model)),
                            ("duration_ms", Value::Number(elapsed_ms.into())),
                        ],
                    );
                    add_retry_exhaustion(&mut body, &error);
                    let _ = out_tx.send(body).await;
                }
            }
        };
        let result = out_tx.run(&wire, rx, &stop, work).await;
        let suppressed = cancel.is_cancelled();
        let terminal = if suppressed && !stop.is_cancelled() {
            send_line(&wire, completion_event_body(&request_id, "cancelled", [])).await
        } else if result.is_err()
            && !stop.is_cancelled()
            && matches!(result, Err(publisher::OutputFailure::Full))
        {
            publisher::terminal(
                &wire,
                &stop,
                &out_tx.abandonment_token(),
                completion_error_body(&request_id, ADMISSION_FAILURE),
                "output_backpressure",
            )
            .await
        } else {
            Ok(())
        };
        cancel.cancel();
        completions.finish(&request_id, &run).await;
        terminal?;
        match result {
            Err(publisher::OutputFailure::WriterClosed) => Err(TransportError::WriterClosed),
            _ => Ok(()),
        }
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_completion_attempt(
    client: &reqwest::Client,
    config: &Config,
    token: Option<&str>,
    model: &str,
    messages: &[Message],
    tools: Option<&[Value]>,
    reasoning_effort: Option<&str>,
    response_format: Option<&Value>,
    request_additions: Option<&Map<String, Value>>,
    cancel: CancellationToken,
    out_tx: &Publisher,
    request_id: &str,
) -> Result<StreamOutcome, StreamError> {
    let id_for_text = request_id.to_owned();
    let tx_for_text = out_tx.clone();
    let suppress_text_deltas = response_format.is_some();
    let id_for_reasoning = request_id.to_owned();
    let tx_for_reasoning = out_tx.clone();
    let id_for_retry = request_id.to_owned();
    let tx_for_retry = out_tx.clone();
    let mut reasoning_started_at: Option<Instant> = None;

    run_chat_stream_with_retry_progress_and_format_and_additions(
        client,
        &config.retry_policy,
        &config.chat_endpoint(),
        token,
        &config.auth_header,
        model,
        messages,
        tools,
        reasoning_effort,
        response_format,
        request_additions,
        cancel,
        move |text| {
            if !suppress_text_deltas {
                let _ = tx_for_text.try_send(completion_event_body(
                    &id_for_text,
                    "text_delta",
                    [("text", Value::String(text.to_owned()))],
                ));
            }
        },
        move |event| match event {
            ReasoningEvent::Delta(text) => {
                if reasoning_started_at.is_none() {
                    reasoning_started_at = Some(Instant::now());
                }
                let _ = tx_for_reasoning.try_send(completion_event_body(
                    &id_for_reasoning,
                    "reasoning_delta",
                    [("text", Value::String(text.to_owned()))],
                ));
            }
            ReasoningEvent::End { text } => {
                let duration_ms = reasoning_started_at
                    .map(|started| started.elapsed().as_millis() as u64)
                    .unwrap_or(0);
                let _ = tx_for_reasoning.try_send(completion_event_body(
                    &id_for_reasoning,
                    "reasoning_end",
                    [
                        ("text", Value::String(text.to_owned())),
                        ("duration_ms", Value::Number(duration_ms.into())),
                    ],
                ));
            }
        },
        move |progress| {
            let _ = tx_for_retry.try_send(completion_event_body_from_iter(
                &id_for_retry,
                "retry",
                progress.fields(),
            ));
        },
    )
    .await
}

fn completion_event_body<const N: usize>(
    request_id: &str,
    event: &str,
    fields: [(&str, Value); N],
) -> Map<String, Value> {
    completion_event_body_from_iter(request_id, event, fields)
}

fn completion_event_body_from_iter<K: AsRef<str>>(
    request_id: &str,
    event: &str,
    fields: impl IntoIterator<Item = (K, Value)>,
) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("kind".into(), Value::String(event.to_owned()));
    body.insert("request_id".into(), Value::String(request_id.to_owned()));
    for (name, value) in fields {
        body.insert(name.as_ref().to_owned(), value);
    }
    body
}

fn completion_error_body(request_id: &str, message: &str) -> Map<String, Value> {
    completion_event_body(
        request_id,
        "failed",
        [("message", Value::String(message.to_owned()))],
    )
}

/// The start of what the service sent, for a message.
fn snippet(text: &str) -> String {
    let end = text.floor_char_boundary(200);
    let more = if end < text.len() { "…" } else { "" };
    format!("{}{more}", &text[..end])
}

fn valid_tool_call_arguments(call: &ToolCall) -> bool {
    matches!(
        serde_json::from_str::<Value>(&call.function.arguments),
        Ok(Value::Object(_))
    )
}

struct ToolCallParseFailure {
    id: Option<String>,
    error: String,
}

struct ParsedMessage {
    message: Message,
    tool_call_failures: Vec<ToolCallParseFailure>,
}

fn provider_message_reasoning(
    message: &Map<String, Value>,
    provider: &str,
    base_url: &str,
    model: Option<&str>,
) -> Result<Option<ReasoningContinuation>, String> {
    let Some(context) = message.get("provider_context").and_then(Value::as_object) else {
        return Ok(None);
    };
    if context.get("provider").and_then(Value::as_str) != Some(provider)
        || context.get("base_url").and_then(Value::as_str) != Some(base_url)
        || context.get("format").and_then(Value::as_str) != Some(REASONING_CONTEXT_FORMAT)
    {
        return Ok(None);
    }
    let context_model = context.get("model").and_then(Value::as_str);
    if context_model != model {
        return Ok(None);
    }
    let artifact = context
        .get("artifact")
        .and_then(Value::as_object)
        .ok_or_else(|| "compatible provider_context has invalid reasoning artifact".to_owned())?;
    ReasoningContinuation::from_object(artifact)?
        .ok_or_else(|| "compatible provider_context contains no reasoning continuation".to_owned())
        .map(Some)
}

fn parse_provider_message(
    value: Option<&Value>,
    provider: &str,
    base_url: &str,
    model: Option<&str>,
) -> Result<ParsedMessage, String> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| "completion.request `message` must be an object".to_owned())?;
    let role = obj
        .get("role")
        .and_then(Value::as_str)
        .ok_or_else(|| "completion.request message missing `role`".to_owned())?;
    let content = obj.get("content").and_then(|v| match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    });
    match role {
        "user" => {
            let text = non_empty_message_content("user", content)?;
            Ok(ParsedMessage {
                message: Message::User { content: text },
                tool_call_failures: Vec::new(),
            })
        }
        "system" => {
            let text = non_empty_message_content("system", content)?;
            Ok(ParsedMessage {
                message: Message::System { content: text },
                tool_call_failures: Vec::new(),
            })
        }
        "assistant" => {
            let mut tool_calls = Vec::new();
            let mut tool_call_failures = Vec::new();
            if let Some(arr) = obj.get("tool_calls").and_then(Value::as_array) {
                for v in arr {
                    match serde_json::from_value::<ToolCall>(v.clone()) {
                        Ok(tc) => {
                            if valid_tool_call_arguments(&tc) {
                                tool_calls.push(tc);
                            } else {
                                tool_call_failures.push(ToolCallParseFailure {
                                    id: Some(tc.id.clone()),
                                    error: "function.arguments is not a JSON object".to_owned(),
                                });
                            }
                        }
                        Err(e) => {
                            let id = v.get("id").and_then(Value::as_str).map(str::to_owned);
                            tool_call_failures.push(ToolCallParseFailure {
                                id,
                                error: e.to_string(),
                            });
                        }
                    }
                }
            }
            let content = content.filter(|s| !s.trim().is_empty());
            if content.is_none() && tool_calls.is_empty() {
                return Err(
                    "assistant message must have non-empty `content` or `tool_calls`".to_owned(),
                );
            }
            let reasoning = provider_message_reasoning(obj, provider, base_url, model)?;
            Ok(ParsedMessage {
                message: Message::Assistant {
                    content,
                    tool_calls,
                    reasoning,
                },
                tool_call_failures,
            })
        }
        "tool" => {
            let text = required_message_content("tool", content)?;
            let tool_call_id = obj
                .get("tool_call_id")
                .and_then(Value::as_str)
                .ok_or_else(|| "tool message missing `tool_call_id`".to_owned())?
                .to_owned();
            Ok(ParsedMessage {
                message: Message::Tool {
                    content: text,
                    tool_call_id,
                },
                tool_call_failures: Vec::new(),
            })
        }
        other => Err(format!("unknown message role `{other}`")),
    }
}

fn non_empty_message_content(role: &str, content: Option<String>) -> Result<String, String> {
    content
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("{role} message `content` must be non-empty"))
}

fn required_message_content(role: &str, content: Option<String>) -> Result<String, String> {
    content.ok_or_else(|| format!("{role} message missing `content`"))
}

fn completion_request_has_model_input(history: &[Message]) -> bool {
    history.iter().any(|message| match message {
        Message::User { content } => !content.trim().is_empty(),
        Message::Tool { .. } => true,
        Message::System { .. } | Message::Assistant { .. } => false,
    })
}

fn models_listed_body(models: &[ModelInfo]) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("kind".into(), "models.listed".into());
    m.insert(
        "models".into(),
        Value::Array(
            models
                .iter()
                .map(|mi| Value::String(mi.id.clone()))
                .collect(),
        ),
    );
    let ctx_map: Map<String, Value> = models
        .iter()
        .filter_map(|mi| {
            mi.context_window
                .map(|cw| (mi.id.clone(), Value::Number(cw.into())))
        })
        .collect();
    if !ctx_map.is_empty() {
        m.insert("context_windows".into(), Value::Object(ctx_map));
    }
    let caps: Map<String, Value> = models
        .iter()
        .filter(|mi| !mi.reasoning_efforts.is_empty())
        .map(|mi| {
            let levels = mi
                .reasoning_efforts
                .iter()
                .cloned()
                .map(Value::String)
                .collect::<Vec<_>>();
            let mut reasoning = Map::new();
            reasoning.insert("levels".into(), Value::Array(levels));
            if let Some(default) = &mi.default_reasoning_effort {
                reasoning.insert("default".into(), Value::String(default.clone()));
            }
            let mut entry = Map::new();
            entry.insert("reasoning".into(), Value::Object(reasoning));
            (mi.id.clone(), Value::Object(entry))
        })
        .collect();
    if !caps.is_empty() {
        m.insert("model_capabilities".into(), Value::Object(caps));
    }
    m
}

fn add_retry_exhaustion(body: &mut Map<String, Value>, error: &StreamError) {
    if let StreamError::Exhausted { retry, .. } = error {
        if let Ok(value) = serde_json::to_value(retry) {
            body.insert("retry".into(), value);
        }
    }
}

fn models_failed_body(error: &StreamError) -> Map<String, Value> {
    let mut body = Map::from_iter([
        ("kind".to_owned(), Value::from("models.failed")),
        ("message".to_owned(), Value::from(error.to_string())),
    ]);
    match error {
        StreamError::Unauthorized { body: reason } => {
            body.insert("code".into(), "unauthorized".into());
            body.insert(
                "message".into(),
                format!("HTTP 401: {}", snippet(reason)).into(),
            );
        }
        StreamError::Http {
            status,
            body: reason,
        } => {
            body.insert(
                "message".into(),
                format!("HTTP {status}: {}", snippet(reason)).into(),
            );
        }
        _ => {}
    }
    body
}

fn reasoning_provider_context(
    config: &Config,
    model: &str,
    reasoning: Option<&ReasoningContinuation>,
) -> Option<Value> {
    let reasoning = reasoning?;
    Some(serde_json::json!({
        "provider": config.provider_name,
        "base_url": config.base_url,
        "model": model,
        "format": REASONING_CONTEXT_FORMAT,
        "artifact": reasoning.artifact(),
    }))
}
