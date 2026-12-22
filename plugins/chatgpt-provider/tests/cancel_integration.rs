//! Cancellable-completion integration test.
//!
//! Drives the real dispatch loop (`run_dispatch_loop`) against a
//! hand-rolled local TCP server — the same style as
//! openai-provider's `stream_integration.rs`, which speaks just enough
//! HTTP/1.1 to satisfy reqwest's streaming reader.
//!
//! Cancelling a direct request aborts its HTTP stream without a terminal
//! event. Unknown cancellations leave subsequent requests unaffected.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chatgpt_provider::auth::AuthStore;
use chatgpt_provider::catalog::ToolCatalog;
use chatgpt_provider::config::ServeArgs;
use chatgpt_provider::dispatcher::{run_dispatch_loop, DispatcherContext};
use chatgpt_provider::responses::{ResponsesClient, StreamLimits};
use chatgpt_provider::state::Chats;

use chatgpt_provider::transport::{Incoming, Line, TransportError};

use serde_json::{Map, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

const PROVIDER: &str = "chatgpt";

fn test_responses_client(base_url: String) -> ResponsesClient {
    ResponsesClient::with_http(
        reqwest::Client::builder().build().expect("HTTP client"),
        base_url,
        "test-installation".into(),
        "nefor_test".into(),
    )
}

fn kind(suffix: &str) -> String {
    format!("{PROVIDER}.{suffix}")
}

/// Build an input line from `test-caller` carrying `kind` + fields.
fn event_env(k: &str, fields: &[(&str, Value)]) -> Incoming {
    let mut body = Map::new();
    body.insert("kind".into(), Value::String(k.to_owned()));
    for (name, v) in fields {
        body.insert((*name).into(), v.clone());
    }
    Incoming {
        from: "test-caller".into(),
        body,
    }
}

fn event_body(msg: &Line) -> Option<&Map<String, Value>> {
    Some(msg)
}

/// Drain everything available within `dur`, returning the event bodies.
async fn drain_for(rx: &mut mpsc::Receiver<Line>, dur: Duration) -> Vec<Map<String, Value>> {
    let deadline = tokio::time::Instant::now() + dur;
    let mut out = Vec::new();
    while let Ok(Some(msg)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let Some(m) = event_body(&msg) {
            out.push(m.clone());
        }
    }
    out
}

/// Await the next event whose `kind` matches, up to `dur`.
async fn wait_for_kind(
    rx: &mut mpsc::Receiver<Line>,
    want: &str,
    dur: Duration,
) -> Option<Map<String, Value>> {
    let deadline = tokio::time::Instant::now() + dur;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(msg)) => {
                if let Some(m) = event_body(&msg) {
                    if m.get("kind").and_then(Value::as_str) == Some(want) {
                        return Some(m.clone());
                    }
                }
            }
            Ok(None) | Err(_) => return None,
        }
    }
}

async fn wait_for_completion_event(
    rx: &mut mpsc::Receiver<Line>,
    request_id: &str,
    terminal_event: &str,
    dur: Duration,
) -> Option<Map<String, Value>> {
    let deadline = tokio::time::Instant::now() + dur;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(msg)) => {
                if let Some(body) = event_body(&msg) {
                    if body.get("kind").and_then(Value::as_str) == Some(&kind("completion.event"))
                        && body.get("request_id").and_then(Value::as_str) == Some(request_id)
                        && body.get("event").and_then(Value::as_str) == Some(terminal_event)
                    {
                        return Some(body.clone());
                    }
                }
            }
            Ok(None) | Err(_) => return None,
        }
    }
}

/// Read a request off the socket until the header terminator. Enough to
/// confirm the POST arrived before we script the response.
async fn read_request(stream: &mut tokio::net::TcpStream) -> String {
    let mut buf = vec![0u8; 4096];
    let mut acc = String::new();
    while !acc.contains("\r\n\r\n") {
        let n = stream.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        acc.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    acc
}

async fn read_request_json(stream: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let count = stream.read(&mut buffer).await.expect("read request");
        assert!(count > 0, "request closed before body");
        bytes.extend_from_slice(&buffer[..count]);
        let Some(header_end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&bytes[..header_end]);
        let length = headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length: ")
                    .and_then(|value| value.parse::<usize>().ok())
            })
            .unwrap_or(0);
        let body_start = header_end + 4;
        if bytes.len() >= body_start + length {
            return serde_json::from_slice(&bytes[body_start..body_start + length])
                .expect("request JSON");
        }
    }
}

async fn expect_cancelled_socket(stream: &mut tokio::net::TcpStream) {
    // Cancelling before the client consumes the headers can reset the socket.
    match stream.read(&mut [0]).await {
        Ok(0) => {}
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
        other => panic!("expected the cancelled connection to close, got {other:?}"),
    }
}

#[tokio::test]
async fn cancel_aborts_inflight_completion_and_provider_serves_next() {
    // --- local HTTP server: conn1 hangs open (cancel target), conn2
    //     streams a full completion. ---
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (request_tx, mut request_rx) = mpsc::channel::<String>(2);

    let server = tokio::spawn(async move {
        let (mut s1, _) = listener.accept().await.expect("accept 1");
        let request = read_request_json(&mut s1).await;
        let headers =
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
        s1.write_all(headers.as_bytes()).await.expect("headers");
        request_tx.send(request.to_string()).await.unwrap();
        expect_cancelled_socket(&mut s1).await;

        // conn2: full streaming response with a delta + completion.
        let (mut s2, _) = listener.accept().await.expect("accept 2");
        let request = read_request_json(&mut s2).await;
        request_tx.send(request.to_string()).await.unwrap();
        let body = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n\
                    data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n\
                    data: [DONE]\n\n";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = s2.write_all(response.as_bytes()).await;
        let _ = s2.shutdown().await;
    });

    let args = Arc::new(ServeArgs {
        provider_name: PROVIDER.into(),
        base_url: format!("http://{addr}"),
        stream_retry_timeout_seconds: None,
    });
    let chats = Arc::new(Chats::with_default_model(None));
    let dir = tempfile::tempdir().expect("tempdir");
    let auth = Arc::new(
        AuthStore::load_from_disk(&dir.path().join("auth.json"))
            .await
            .expect("auth store"),
    );
    // Static token → Connected without any network refresh.
    let _ = auth.apply_auth_set("test-token".into()).await;
    let catalog = Arc::new(ToolCatalog::new());
    let responses_client = Arc::new(test_responses_client(format!("http://{addr}")));

    let (out_tx, mut out_rx) = mpsc::channel::<Line>(256);
    let ctx = DispatcherContext::new(args, chats, auth, catalog, responses_client, out_tx);

    let (in_tx, in_rx) = mpsc::channel::<std::io::Result<Incoming>>(64);
    let loop_handle = tokio::spawn(run_dispatch_loop(ctx, in_rx));

    in_tx
        .send(Ok(event_env(
            &kind("completion.request"),
            &[
                ("request_id", Value::String("shared-id".into())),
                ("system", Value::String("top-level system".into())),
                ("model", Value::String("test-model".into())),
                (
                    "messages",
                    serde_json::json!([
                        {"role":"system","content":"be concise"},
                        {"role":"user","content":"hi"}
                    ]),
                ),
            ],
        )))
        .await
        .expect("send completion c1");

    let request = tokio::time::timeout(Duration::from_secs(5), request_rx.recv())
        .await
        .expect("c1 completion should POST to the backend")
        .expect("captured request");
    assert_eq!(
        request.matches("top-level system").count(),
        1,
        "top-level system prompt must occur exactly once: {request}"
    );
    assert_eq!(
        request.matches("be concise").count(),
        1,
        "inline system prompt must occur exactly once: {request}"
    );
    assert_eq!(request.matches(r#""type":"web_search""#).count(), 0);

    let assert_not_cancelled_terminal = |msg: &Line| {
        if msg["kind"] == kind("completion.event") && msg["request_id"] == "shared-id" {
            assert!(
                !matches!(
                    msg["event"].as_str(),
                    Some("completed" | "error" | "failed")
                ),
                "unexpected terminal for shared-id: {msg:?}"
            );
        }
    };
    // --- 2. cancel c1, plus an unknown-id cancel (must be a no-op) ---
    in_tx
        .send(Ok(event_env(
            &kind("completion.cancel"),
            &[("request_id", Value::String("shared-id".into()))],
        )))
        .await
        .expect("send cancel c1");
    in_tx
        .send(Ok(event_env(
            &kind("completion.cancel"),
            &[("request_id", Value::String("ghost".into()))],
        )))
        .await
        .expect("send cancel ghost");

    in_tx
        .send(Ok(event_env(
            &kind("completion.request"),
            &[
                ("request_id", Value::String("c2".into())),
                ("model", Value::String("test-model".into())),
                (
                    "messages",
                    serde_json::json!([{"role":"user","content":"again"}]),
                ),
            ],
        )))
        .await
        .expect("send completion c2");

    tokio::time::timeout(Duration::from_secs(5), async {
        for expected in ["text_delta", "completed"] {
            loop {
                let msg = out_rx.recv().await.expect("dispatch output");
                assert_not_cancelled_terminal(&msg);
                if msg["kind"] == kind("completion.event")
                    && msg["request_id"] == "c2"
                    && matches!(
                        msg["event"].as_str(),
                        Some("text_delta" | "completed" | "error")
                    )
                {
                    assert_eq!(msg["event"], expected, "{msg:?}");
                    assert_eq!(msg["text"], "hello");
                    break;
                }
            }
        }
    })
    .await
    .expect("c2 must stream and complete");
    let request = request_rx.recv().await.expect("captured c2 request");
    assert_eq!(request.matches(r#""type":"web_search""#).count(), 0);
    for msg in drain_for(&mut out_rx, Duration::from_millis(600)).await {
        assert_not_cancelled_terminal(&msg);
    }

    // Clean shutdown: drop the sender so the loop returns.
    drop(in_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), loop_handle).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
}

#[tokio::test]
async fn invalid_direct_completion_options_fail_once_before_http() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let server_hits = hits.clone();
    let server = tokio::spawn(async move {
        if let Ok(Ok((_stream, _))) =
            tokio::time::timeout(Duration::from_millis(750), listener.accept()).await
        {
            server_hits.fetch_add(1, Ordering::SeqCst);
        }
    });

    let args = Arc::new(ServeArgs {
        provider_name: PROVIDER.into(),
        base_url: format!("http://{addr}"),
        stream_retry_timeout_seconds: None,
    });
    let chats = Arc::new(Chats::with_default_model(None));
    let dir = tempfile::tempdir().expect("tempdir");
    let auth = Arc::new(
        AuthStore::load_from_disk(&dir.path().join("auth.json"))
            .await
            .expect("auth store"),
    );
    let _ = auth.apply_auth_set("test-token".into()).await;
    let catalog = Arc::new(ToolCatalog::new());
    catalog
        .register_from(
            "tool-gate",
            ToolCatalog::parse_tools(&serde_json::json!([{
                "name": "alpha", "description": "Alpha", "input_schema": {"type": "object"}
            }])),
        )
        .await;
    let (out_tx, mut out_rx) = mpsc::channel::<Line>(256);
    let ctx = DispatcherContext::new(
        args,
        chats,
        auth,
        catalog,
        Arc::new(test_responses_client(format!("http://{addr}"))),
        out_tx,
    );
    let (in_tx, in_rx) = mpsc::channel::<std::io::Result<Incoming>>(64);
    let loop_handle = tokio::spawn(run_dispatch_loop(ctx, in_rx));

    let invalid = [
        ("true", serde_json::json!(true)),
        ("null", serde_json::json!(null)),
        ("number", serde_json::json!(7)),
        ("string", serde_json::json!("alpha")),
        ("object", serde_json::json!({"name": "alpha"})),
        ("mixed", serde_json::json!(["alpha", 7])),
        ("inline", serde_json::json!([{"name": "alpha"}])),
        ("mixed-spec", serde_json::json!(["alpha", {"name": "beta"}])),
        ("empty-name", serde_json::json!([" "])),
        ("duplicate", serde_json::json!(["alpha", "alpha"])),
    ];
    for (request_id, tools) in invalid {
        in_tx
            .send(Ok(event_env(
                &kind("completion.request"),
                &[
                    ("request_id", Value::String(request_id.into())),
                    ("model", Value::String("test-model".into())),
                    ("tools", tools),
                    (
                        "messages",
                        serde_json::json!([{"role":"user","content":"hello"}]),
                    ),
                ],
            )))
            .await
            .expect("submit invalid completion");
        wait_for_completion_event(&mut out_rx, request_id, "failed", Duration::from_secs(2))
            .await
            .expect("one correlated failure");
    }

    let invalid_provider_options = [
        ("provider-options-null", serde_json::json!(null)),
        ("provider-options-array", serde_json::json!([])),
        (
            "provider-options-null-tier",
            serde_json::json!({"service_tier": null}),
        ),
        (
            "provider-options-other-tier",
            serde_json::json!({"service_tier": "standard"}),
        ),
        (
            "provider-options-unknown-field",
            serde_json::json!({"service_tier": "fast", "unknown": true}),
        ),
    ];
    for (request_id, provider_options) in invalid_provider_options {
        in_tx
            .send(Ok(event_env(
                &kind("completion.request"),
                &[
                    ("request_id", Value::String(request_id.into())),
                    ("model", Value::String("test-model".into())),
                    ("provider_options", provider_options),
                    (
                        "messages",
                        serde_json::json!([{"role":"user","content":"hello"}]),
                    ),
                ],
            )))
            .await
            .expect("submit invalid completion");
        wait_for_completion_event(&mut out_rx, request_id, "failed", Duration::from_secs(2))
            .await
            .expect("one correlated failure");
    }

    let extra = drain_for(&mut out_rx, Duration::from_millis(100)).await;
    assert!(
        extra.iter().all(|event| {
            event.get("kind").and_then(Value::as_str) != Some(&kind("completion.event"))
        }),
        "invalid requests emitted extra completion events: {extra:?}"
    );
    server.await.expect("server");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "rejection reached HTTP");

    drop(in_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), loop_handle).await;
}

#[tokio::test]
async fn direct_completions_keep_independent_local_allowlists() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (request_tx, mut request_rx) = mpsc::channel::<Value>(2);
    let server = tokio::spawn(async move {
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let request_tx = request_tx.clone();
            tasks.push(tokio::spawn(async move {
                let request = read_request_json(&mut stream).await;
                request_tx.send(request).await.expect("capture request");
                let body = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"done\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\"}}\n\ndata: [DONE]\n\n";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(), body
                );
                stream.write_all(response.as_bytes()).await.expect("response");
            }));
        }
        for task in tasks {
            task.await.expect("connection task");
        }
    });

    let args = Arc::new(ServeArgs {
        provider_name: PROVIDER.into(),
        base_url: format!("http://{addr}"),
        stream_retry_timeout_seconds: None,
    });
    let chats = Arc::new(Chats::with_default_model(None));
    let dir = tempfile::tempdir().expect("tempdir");
    let auth = Arc::new(
        AuthStore::load_from_disk(&dir.path().join("auth.json"))
            .await
            .expect("auth store"),
    );
    let _ = auth.apply_auth_set("test-token".into()).await;
    let catalog = Arc::new(ToolCatalog::new());
    catalog
        .register_from(
            "tool-gate",
            ToolCatalog::parse_tools(&serde_json::json!([
                {"name":"alpha","owner":"tool-gate","description":"Alpha","input_schema":{"type":"object","properties":{"a":{"type":"string"}}}},
                {"name":"beta","owner":"tool-gate","description":"Beta","input_schema":{"type":"object","properties":{"b":{"type":"integer"}}}}
            ])),
        )
        .await;
    let (out_tx, mut out_rx) = mpsc::channel::<Line>(256);
    let ctx = DispatcherContext::new(
        args,
        chats,
        auth,
        catalog,
        Arc::new(test_responses_client(format!("http://{addr}"))),
        out_tx,
    );
    let (in_tx, in_rx) = mpsc::channel::<std::io::Result<Incoming>>(64);
    let loop_handle = tokio::spawn(run_dispatch_loop(ctx, in_rx));

    for (request_id, tool, provider_options) in [
        (
            "request-alpha",
            "alpha",
            Some(serde_json::json!({"service_tier": "fast"})),
        ),
        ("request-beta", "beta", None),
    ] {
        let mut fields = vec![
            ("request_id", Value::String(request_id.into())),
            ("model", Value::String("test-model".into())),
            ("tools", serde_json::json!([tool])),
            (
                "messages",
                serde_json::json!([{"role":"user","content":request_id}]),
            ),
        ];
        if let Some(provider_options) = provider_options {
            fields.push(("provider_options", provider_options));
        }
        in_tx
            .send(Ok(event_env(&kind("completion.request"), &fields)))
            .await
            .expect("submit completion");
    }

    let first = request_rx.recv().await.expect("first HTTP request");
    let second = request_rx.recv().await.expect("second HTTP request");
    let mut observed = [first, second]
        .into_iter()
        .map(|request| {
            let prompt = request["input"][0]["content"][0]["text"]
                .as_str()
                .expect("prompt")
                .to_owned();
            let tools = request["tools"].as_array().expect("tools");
            assert_eq!(
                tools.len(),
                1,
                "each request keeps only its selected routed tool"
            );
            let tool = tools[0]["name"].as_str().expect("tool name").to_owned();
            assert_eq!(tools[0]["parameters"]["type"], "object");
            let service_tier = request
                .get("service_tier")
                .and_then(Value::as_str)
                .map(str::to_owned);
            (prompt, tool, service_tier)
        })
        .collect::<Vec<_>>();
    observed.sort();
    assert_eq!(
        observed,
        vec![
            (
                "request-alpha".into(),
                "alpha".into(),
                Some("priority".into())
            ),
            ("request-beta".into(), "beta".into(), None)
        ]
    );

    for request_id in ["request-alpha", "request-beta"] {
        let completed =
            wait_for_completion_event(&mut out_rx, request_id, "completed", Duration::from_secs(5))
                .await
                .expect("completion settles");
        assert_eq!(completed["text"], "done");
        assert_eq!(completed["model"], "test-model");
        assert!(completed["duration_ms"].as_u64().is_some());
    }

    drop(in_tx);
    server.await.expect("server");
    let _ = tokio::time::timeout(Duration::from_secs(2), loop_handle).await;
}

#[tokio::test]
async fn cancelling_compaction_drops_http_but_same_id_completion_finishes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (in_tx, mut out_rx, loop_handle) =
        start_direct_harness(url.clone(), test_responses_client(url)).await;
    in_tx
        .send(Ok(event_env(
            &kind("compaction.request"),
            &[
                ("request_id", Value::from("shared-id")),
                ("conversation_id", Value::from("conversation")),
                ("model", Value::from("test-model")),
                (
                    "messages",
                    serde_json::json!([{"role":"user","content":"remember this"}]),
                ),
            ],
        )))
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut compact, _) = listener.accept().await.unwrap();
        let request = read_request_json(&mut compact).await;
        assert_eq!(request["input"][1]["type"], "compaction_trigger");
        compact.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await.unwrap();

        submit_direct_completion(&in_tx, "shared-id").await;
        let (mut generation, _) = listener.accept().await.unwrap();
        let _ = read_request_json(&mut generation).await;
        assert_eq!(compact.try_read(&mut [0]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        in_tx.send(Ok(event_env(&kind("compaction.cancel"), &[("request_id", Value::from("shared-id"))]))).await.unwrap();
        expect_cancelled_socket(&mut compact).await;
        generation.write_all(concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
            "data: [DONE]\n\n"
        ).as_bytes()).await.unwrap();
        generation.shutdown().await.unwrap();
        let done = wait_for_completion_event(&mut out_rx, "shared-id", "completed", Duration::from_secs(5)).await.expect("same-id completion");
        assert_eq!(done["text"], "hello");
    }).await.expect("completion must run alongside compaction and survive its cancellation");
    finish_harness(in_tx, loop_handle).await;
}

#[tokio::test]
async fn compaction_reports_its_retries() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base_url = format!("http://{}", listener.local_addr().expect("addr"));
    let server = tokio::spawn(async move {
        let (mut silent, _) = listener.accept().await.expect("accept");
        let _ = read_request_json(&mut silent).await;
        let replies = vec![ScriptedSseReply::complete(concat!(
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"compaction\",\"encrypted_content\":\"sealed\"},\"output_index\":0}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\"}}\n\n"
        ))];
        serve_scripted_sse(listener, replies, Arc::new(AtomicUsize::new(0))).await;
    });
    let client = ResponsesClient::with_http_and_limits(
        reqwest::Client::builder().build().expect("HTTP client"),
        base_url.clone(),
        "test-installation".into(),
        "nefor_test".into(),
        StreamLimits {
            response_headers: Duration::from_millis(200),
            ..StreamLimits::default()
        },
    );
    let (in_tx, mut out_rx, loop_handle) = start_direct_harness(base_url, client).await;
    in_tx
        .send(Ok(event_env(
            &kind("compaction.request"),
            &[
                ("request_id", Value::from("compact")),
                ("conversation_id", Value::from("conversation")),
                ("model", Value::from("test-model")),
                (
                    "messages",
                    serde_json::json!([{"role":"user","content":"remember this"}]),
                ),
            ],
        )))
        .await
        .expect("compaction request");
    let retry = wait_for_kind(
        &mut out_rx,
        &kind("compaction.retry"),
        Duration::from_secs(5),
    )
    .await
    .expect("the retry is reported");
    assert_eq!(retry["request_id"], "compact");
    assert_eq!(retry["attempt"], 1);
    assert_eq!(retry["message"], "no response headers after 200ms");
    assert!(retry["delay_ms"].as_u64().is_some_and(|delay| delay > 0));
    let result = wait_for_kind(
        &mut out_rx,
        &kind("compaction.result"),
        Duration::from_secs(5),
    )
    .await
    .expect("the retry compacts");
    assert_eq!(
        result["model_context_artifact"]["items"][0]["encrypted_content"],
        "sealed"
    );
    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

#[tokio::test]
async fn direct_compaction_preserves_fast_service_tier_and_checkpoint_before_tail() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (request_tx, mut request_rx) = mpsc::channel::<Value>(1);
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        request_tx
            .send(read_request_json(&mut stream).await)
            .await
            .expect("capture request");
        let body = concat!(
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"compaction\",\"encrypted_content\":\"sealed\"},\"output_index\":0}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
            "data: [DONE]\n\n"
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("response");
    });

    let (in_tx, mut out_rx, loop_handle) = start_direct_harness_with_budget(
        format!("http://{addr}"),
        test_responses_client(format!("http://{addr}")),
        None,
    )
    .await;
    in_tx
        .send(Ok(event_env(
            &kind("compaction.request"),
            &[
                ("request_id", Value::from("compact-fast")),
                ("conversation_id", Value::from("conversation")),
                ("model", Value::from("test-model")),
                ("provider_options", serde_json::json!({"service_tier":"fast"})),
                ("model_context_artifact", serde_json::json!({"items":[
                    {"type":"message","role":"user","content":[{"type":"input_text","text":"original"}]},
                    {"type":"compaction","encrypted_content":"prior"}
                ]})),
                ("messages", serde_json::json!([
                    {"role":"assistant","content":"first","provider_context":{
                        "provider":PROVIDER,"model":"test-model","format":"chatgpt.responses.output_items.v1",
                        "artifact":{"items":[{"type":"message","role":"assistant",
                            "content":[{"type":"output_text","text":"native"}]}]}
                    }},
                    {"role":"user","content":"second"}
                ])),
            ],
        )))
        .await
        .expect("compact request");

    let request = tokio::time::timeout(Duration::from_secs(5), request_rx.recv())
        .await
        .expect("compaction POST")
        .expect("compaction request");
    assert_eq!(request["service_tier"], "priority");
    assert_eq!(request["tools"].as_array().map(Vec::len), Some(0));
    let input = request["input"].as_array().unwrap();
    assert_eq!(input.len(), 5);
    assert_eq!(input[0]["role"], "user");
    assert_eq!(input[0]["content"][0]["text"], "original");
    assert_eq!(input[1]["type"], "compaction");
    assert_eq!(input[1]["encrypted_content"], "prior");
    assert_eq!(input[2]["role"], "assistant");
    assert_eq!(input[2]["content"][0]["text"], "first");
    assert_eq!(input[3]["role"], "user");
    assert_eq!(input[3]["content"][0]["text"], "second");
    assert_eq!(input[4]["type"], "compaction_trigger");
    let result = wait_for_kind(
        &mut out_rx,
        &kind("compaction.result"),
        Duration::from_secs(5),
    )
    .await
    .expect("compaction result");
    assert_eq!(result["request_id"], "compact-fast");
    assert_eq!(result["model"], "test-model");
    assert_eq!(
        result["model_context_artifact"]["items"],
        serde_json::json!([{"type":"compaction","encrypted_content":"sealed"}])
    );

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

#[tokio::test]
async fn legacy_native_web_context_replays_without_hosted_activity() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_server = hits.clone();
    let (request_tx, mut request_rx) = mpsc::channel::<Value>(2);
    let server = tokio::spawn(async move {
        let replies = [
            concat!(
                "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"web_search_call\",\"id\":\"ws_1\",\"status\":\"in_progress\"}}\n\n",
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"found\"}\n\n",
                "data: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"found\"}]}}\n\n",
                "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"web_search_call\",\"id\":\"ws_1\",\"status\":\"completed\",\"action\":{\"type\":\"search\",\"query\":\"current rust\"}}}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n",
                "data: [DONE]\n\n"
            ),
            concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"continued\"}\n\n",
                "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"continued\"}]}}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r2\"}}\n\n",
                "data: [DONE]\n\n"
            ),
        ];
        for body in replies {
            let (mut stream, _) = listener.accept().await.expect("accept");
            request_tx
                .send(read_request_json(&mut stream).await)
                .await
                .expect("capture request");
            hits_server.fetch_add(1, Ordering::SeqCst);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("response");
        }
    });

    let base_url = format!("http://{addr}");
    let (in_tx, mut out_rx, loop_handle) =
        start_direct_harness(base_url.clone(), test_responses_client(base_url)).await;
    submit_direct_completion(&in_tx, "native-search-1").await;
    let completed = wait_for_completion_event(
        &mut out_rx,
        "native-search-1",
        "completed",
        Duration::from_secs(5),
    )
    .await
    .expect("first completion");
    assert_eq!(completed["text"], "found");
    assert!(completed.get("tool_calls").is_none());
    let provider_context = completed["provider_context"].clone();
    let items = provider_context["artifact"]["items"]
        .as_array()
        .expect("native items");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["type"], "web_search_call");
    assert_eq!(items[0]["id"], "ws_1");
    assert_eq!(items[1]["type"], "message");

    in_tx
        .send(Ok(event_env(
            &kind("completion.request"),
            &[
                ("request_id", Value::String("native-search-2".into())),
                ("model", Value::String("test-model".into())),
                (
                    "messages",
                    serde_json::json!([
                        {"role":"user","content":"find it"},
                        {"role":"assistant","content":"found","provider_context":provider_context},
                        {"role":"user","content":"continue"}
                    ]),
                ),
            ],
        )))
        .await
        .expect("second completion request");
    let second = wait_for_completion_event(
        &mut out_rx,
        "native-search-2",
        "completed",
        Duration::from_secs(5),
    )
    .await
    .expect("second completion");
    assert_eq!(second["text"], "continued");

    let _first_request = request_rx.recv().await.expect("first request");
    let second_request = request_rx.recv().await.expect("second request");
    let replay = second_request["input"].as_array().expect("request input");
    let replay_types = replay
        .iter()
        .filter_map(|item| item.get("type").and_then(Value::as_str))
        .collect::<Vec<_>>();
    assert_eq!(
        replay_types,
        ["message", "web_search_call", "message", "message"]
    );
    let web_search = replay
        .iter()
        .find(|item| item["type"] == "web_search_call")
        .expect("replayed web search");
    assert!(web_search.get("id").is_none());
    assert_eq!(web_search["action"]["query"], "current rust");
    assert_eq!(hits.load(Ordering::SeqCst), 2, "no local tool iteration");
    let trailing = drain_for(&mut out_rx, Duration::from_millis(100)).await;
    assert!(trailing
        .iter()
        .all(|body| body.get("event").and_then(Value::as_str) != Some("tool_call")));

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

struct ScriptedSseReply {
    /// The status line's code and reason, plus any extra header lines.
    status: &'static str,
    body: String,
    declared_length: usize,
    linger: Duration,
}

impl ScriptedSseReply {
    fn complete(body: impl Into<String>) -> Self {
        let body = body.into();
        Self {
            status: "200 OK",
            declared_length: body.len(),
            body,
            linger: Duration::ZERO,
        }
    }

    fn truncated(body: impl Into<String>) -> Self {
        let body = body.into();
        Self {
            status: "200 OK",
            declared_length: body.len() + 64,
            body,
            linger: Duration::ZERO,
        }
    }

    fn stalled(linger: Duration) -> Self {
        Self {
            status: "200 OK",
            body: String::new(),
            declared_length: 64,
            linger,
        }
    }
    fn unavailable_for_30_seconds() -> Self {
        Self {
            status: "503 Service Unavailable\r\nRetry-After: 30",
            ..Self::complete("")
        }
    }

    fn unavailable_without_its_body() -> Self {
        Self {
            status: "503 Service Unavailable",
            ..Self::stalled(Duration::from_millis(600))
        }
    }
}

async fn serve_scripted_sse(
    listener: TcpListener,
    replies: Vec<ScriptedSseReply>,
    hits: Arc<AtomicUsize>,
) {
    for reply in replies {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let _ = read_request_json(&mut stream).await;
        hits.fetch_add(1, Ordering::SeqCst);
        let headers = format!(
            "HTTP/1.1 {}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            reply.status, reply.declared_length,
        );
        stream
            .write_all(headers.as_bytes())
            .await
            .expect("write headers");
        stream
            .write_all(reply.body.as_bytes())
            .await
            .expect("write body");
        if !reply.linger.is_zero() {
            tokio::time::sleep(reply.linger).await;
        }
        stream.shutdown().await.expect("close response");
    }
}

async fn start_direct_harness(
    base_url: String,
    client: ResponsesClient,
) -> (
    mpsc::Sender<std::io::Result<Incoming>>,
    mpsc::Receiver<Line>,
    tokio::task::JoinHandle<Result<(), chatgpt_provider::error::ChatgptError>>,
) {
    start_direct_harness_with_budget(base_url, client, None).await
}

async fn start_direct_harness_with_budget(
    base_url: String,
    client: ResponsesClient,
    retry_budget: Option<Duration>,
) -> (
    mpsc::Sender<std::io::Result<Incoming>>,
    mpsc::Receiver<Line>,
    tokio::task::JoinHandle<Result<(), chatgpt_provider::error::ChatgptError>>,
) {
    let args = Arc::new(ServeArgs {
        provider_name: PROVIDER.into(),
        base_url,
        stream_retry_timeout_seconds: None,
    });
    let chats = Arc::new(Chats::with_default_model(None));
    let dir = tempfile::tempdir().expect("tempdir");
    let auth = Arc::new(
        AuthStore::load_from_disk(&dir.path().join("auth.json"))
            .await
            .expect("auth store"),
    );
    let _ = auth.apply_auth_set("test-token".into()).await;
    let (out_tx, out_rx) = mpsc::channel::<Line>(256);
    let mut ctx = DispatcherContext::new(
        args,
        chats,
        auth,
        Arc::new(ToolCatalog::new()),
        Arc::new(client),
        out_tx,
    )
    .with_pre_output_retry_max_attempts(3);
    if let Some(retry_budget) = retry_budget {
        ctx = ctx.with_pre_output_retry_budget(retry_budget);
    }
    let (in_tx, in_rx) = mpsc::channel::<std::io::Result<Incoming>>(64);
    let loop_handle = tokio::spawn(run_dispatch_loop(ctx, in_rx));
    (in_tx, out_rx, loop_handle)
}

async fn submit_direct_completion(
    in_tx: &mpsc::Sender<std::io::Result<Incoming>>,
    request_id: &str,
) {
    in_tx
        .send(Ok(event_env(
            &kind("completion.request"),
            &[
                ("request_id", Value::String(request_id.into())),
                ("model", Value::String("test-model".into())),
                (
                    "messages",
                    serde_json::json!([
                        {"role":"system","content":"be concise"},
                        {"role":"user","content":"hi"}
                    ]),
                ),
            ],
        )))
        .await
        .expect("completion request");
}

async fn finish_harness(
    in_tx: mpsc::Sender<std::io::Result<Incoming>>,
    loop_handle: tokio::task::JoinHandle<Result<(), chatgpt_provider::error::ChatgptError>>,
) {
    drop(in_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), loop_handle).await;
}

async fn assert_truncated_observation_is_discarded_and_replayed(
    request_id: &str,
    event_body: &str,
) -> Value {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn(serve_scripted_sse(
        listener,
        vec![
            ScriptedSseReply::truncated(event_body),
            ScriptedSseReply::complete(concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"replacement\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r2\"}}\n\n"
            )),
        ],
        hits.clone(),
    ));
    let base_url = format!("http://{addr}");
    let (in_tx, mut out_rx, loop_handle) =
        start_direct_harness(base_url.clone(), test_responses_client(base_url)).await;

    submit_direct_completion(&in_tx, request_id).await;
    let discarded = wait_for_completion_event(
        &mut out_rx,
        request_id,
        "attempt_discarded",
        Duration::from_secs(3),
    )
    .await
    .expect("discarded attempt");
    let decision = wait_for_completion_event(
        &mut out_rx,
        request_id,
        "retry_decision",
        Duration::from_secs(3),
    )
    .await
    .expect("retry decision");
    assert_eq!(decision["retry"], true);
    assert_eq!(decision["retry_reason"], "retryable_provisional_failure");
    wait_for_completion_event(&mut out_rx, request_id, "completed", Duration::from_secs(3))
        .await
        .expect("replacement completion");
    assert_eq!(hits.load(Ordering::SeqCst), 2, "request was replayed once");

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
    Value::Object(discarded)
}

#[tokio::test]
async fn truncated_body_before_output_replays_once_then_succeeds() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let completed = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"retried\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n"
    );
    let server = tokio::spawn(serve_scripted_sse(
        listener,
        vec![
            ScriptedSseReply::truncated(""),
            ScriptedSseReply::complete(completed),
        ],
        hits.clone(),
    ));
    let base_url = format!("http://{addr}");
    let (in_tx, mut out_rx, loop_handle) =
        start_direct_harness(base_url.clone(), test_responses_client(base_url)).await;

    submit_direct_completion(&in_tx, "truncated-replay").await;
    let decision = wait_for_completion_event(
        &mut out_rx,
        "truncated-replay",
        "retry_decision",
        Duration::from_secs(3),
    )
    .await
    .expect("retry decision");
    assert_eq!(decision["attempt"], 1);
    assert_eq!(decision["retry"], true);
    assert_eq!(decision["failure_kind"], "body_read");
    assert_eq!(decision["terminal_event_seen"], false);
    assert_eq!(decision["visible_state_observed"], false);
    assert_eq!(decision["tool_state_observed"], false);
    assert!(decision["error"]
        .as_str()
        .is_some_and(|error| error.contains("source:")));

    let completed = wait_for_completion_event(
        &mut out_rx,
        "truncated-replay",
        "completed",
        Duration::from_secs(3),
    )
    .await
    .expect("retried completion");
    assert_eq!(completed["text"], "retried");
    assert_eq!(completed["stream_attempts"], 2);
    assert_eq!(completed["terminal_event_seen"], true);
    assert_eq!(hits.load(Ordering::SeqCst), 2, "exactly one replay");

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

#[tokio::test]
async fn cancelling_a_recovering_request_lets_the_next_request_through() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn(serve_scripted_sse(
        listener,
        vec![
            ScriptedSseReply::truncated(""),
            ScriptedSseReply::unavailable_for_30_seconds(),
            ScriptedSseReply::complete(concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"answered\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n"
            )),
        ],
        hits.clone(),
    ));
    let base_url = format!("http://{addr}");
    let (in_tx, mut out_rx, loop_handle) =
        start_direct_harness(base_url.clone(), test_responses_client(base_url)).await;

    submit_direct_completion(&in_tx, "killed-worker").await;
    for (attempt, status) in [(1, None), (2, Some(503))] {
        let decision = wait_for_completion_event(
            &mut out_rx,
            "killed-worker",
            "retry_decision",
            Duration::from_secs(5),
        )
        .await
        .expect("each failure is reported");
        assert_eq!(decision["attempt"], attempt);
        assert_eq!(decision["retry"], true);
        if let Some(status) = status {
            assert_eq!(decision["status"], status);
            assert_eq!(decision["error"], "HTTP 503 Service Unavailable");
            assert_eq!(decision["delay_ms"], 30_000, "Retry-After is honoured");
        }
    }
    in_tx
        .send(Ok(event_env(
            &kind("completion.cancel"),
            &[("request_id", Value::String("killed-worker".into()))],
        )))
        .await
        .expect("cancel the recovering request");

    submit_direct_completion(&in_tx, "lead-step").await;
    let completed = wait_for_completion_event(
        &mut out_rx,
        "lead-step",
        "completed",
        Duration::from_secs(5),
    )
    .await
    .expect("the next request is sent and answered");
    assert_eq!(completed["text"], "answered");

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

#[tokio::test]
async fn failed_requests_are_reported_and_retried() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (mut dropped, _) = listener.accept().await.expect("accept");
        let _ = read_request_json(&mut dropped).await;
        drop(dropped);
        let replies = vec![
            ScriptedSseReply::unavailable_without_its_body(),
            ScriptedSseReply::complete(concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"answered\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n"
            )),
        ];
        serve_scripted_sse(listener, replies, Arc::new(AtomicUsize::new(0))).await;
    });
    let base_url = format!("http://{addr}");
    let client = ResponsesClient::with_http_and_limits(
        reqwest::Client::builder().build().expect("HTTP client"),
        base_url.clone(),
        "test-installation".into(),
        "nefor_test".into(),
        StreamLimits {
            response_headers: Duration::from_millis(300),
            ..StreamLimits::default()
        },
    );
    let (in_tx, mut out_rx, loop_handle) = start_direct_harness(base_url, client).await;

    submit_direct_completion(&in_tx, "failing").await;
    let mut reasons = Vec::new();
    for _ in 0..2 {
        let decision = wait_for_completion_event(
            &mut out_rx,
            "failing",
            "retry_decision",
            Duration::from_secs(5),
        )
        .await
        .expect("each failure is reported");
        assert_eq!(decision["retry"], true);
        reasons.push(decision["error"].as_str().expect("reason").to_owned());
    }
    assert!(
        reasons[0].starts_with("could not send Responses request: "),
        "{reasons:?}"
    );
    assert_eq!(
        reasons[1],
        "HTTP 503 Service Unavailable: <response body timed out>"
    );
    let completed =
        wait_for_completion_event(&mut out_rx, "failing", "completed", Duration::from_secs(5))
            .await
            .expect("the retry is answered");
    assert_eq!(completed["text"], "answered");

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

#[tokio::test]
async fn missing_response_headers_are_reported_and_retried() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (mut silent, _) = listener.accept().await.expect("accept");
        let _ = read_request_json(&mut silent).await;
        let reply = ScriptedSseReply::complete(concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"answered\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n"
        ));
        serve_scripted_sse(listener, vec![reply], Arc::new(AtomicUsize::new(0))).await;
    });
    let base_url = format!("http://{addr}");
    let client = ResponsesClient::with_http_and_limits(
        reqwest::Client::builder().build().expect("HTTP client"),
        base_url.clone(),
        "test-installation".into(),
        "nefor_test".into(),
        StreamLimits {
            response_headers: Duration::from_millis(200),
            ..StreamLimits::default()
        },
    );
    let (in_tx, mut out_rx, loop_handle) = start_direct_harness(base_url, client).await;

    submit_direct_completion(&in_tx, "no-headers").await;
    let decision = wait_for_completion_event(
        &mut out_rx,
        "no-headers",
        "retry_decision",
        Duration::from_secs(3),
    )
    .await
    .expect("the user is told about the retry");
    assert_eq!(decision["retry"], true);
    assert_eq!(decision["failure_kind"], "headers_timeout");
    assert_eq!(
        decision["error"],
        "stream error: no response headers after 200ms"
    );
    let completed = wait_for_completion_event(
        &mut out_rx,
        "no-headers",
        "completed",
        Duration::from_secs(5),
    )
    .await
    .expect("the retry is answered");
    assert_eq!(completed["text"], "answered");

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

#[tokio::test]
async fn replay_body_read_stops_at_the_absolute_recovery_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn(serve_scripted_sse(
        listener,
        vec![
            ScriptedSseReply::truncated(""),
            ScriptedSseReply::stalled(Duration::from_millis(1_200)),
        ],
        hits.clone(),
    ));
    let base_url = format!("http://{addr}");
    let retry_budget = Duration::from_millis(600);
    let (in_tx, mut out_rx, loop_handle) = start_direct_harness_with_budget(
        base_url.clone(),
        test_responses_client(base_url),
        Some(retry_budget),
    )
    .await;

    let started = tokio::time::Instant::now();
    submit_direct_completion(&in_tx, "bounded-replay").await;
    let first = wait_for_completion_event(
        &mut out_rx,
        "bounded-replay",
        "retry_decision",
        Duration::from_secs(2),
    )
    .await
    .expect("first retry decision");
    assert_eq!(first["retry"], true);
    let final_decision = wait_for_completion_event(
        &mut out_rx,
        "bounded-replay",
        "retry_decision",
        Duration::from_secs(2),
    )
    .await
    .expect("deadline decision");
    assert_eq!(final_decision["retry"], false);
    assert_eq!(final_decision["retry_reason"], "elapsed_budget_exhausted");
    assert_eq!(final_decision["failure_kind"], "recovery_timeout");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "replay must stop at its short recovery budget, not the 300s SSE idle timeout"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    let failed = wait_for_completion_event(
        &mut out_rx,
        "bounded-replay",
        "error",
        Duration::from_secs(2),
    )
    .await
    .expect("bounded replay failure");
    assert_eq!(failed["stream_attempts"], 2);

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

#[tokio::test]
async fn pre_output_transport_retries_stop_at_attempt_limit() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn(serve_scripted_sse(
        listener,
        (0..3).map(|_| ScriptedSseReply::truncated("")).collect(),
        hits.clone(),
    ));
    let base_url = format!("http://{addr}");
    let (in_tx, mut out_rx, loop_handle) =
        start_direct_harness(base_url.clone(), test_responses_client(base_url)).await;

    submit_direct_completion(&in_tx, "exhausted").await;
    for attempt in 1..=3 {
        let decision = wait_for_completion_event(
            &mut out_rx,
            "exhausted",
            "retry_decision",
            Duration::from_secs(3),
        )
        .await
        .expect("retry decision");
        assert_eq!(decision["attempt"], attempt);
        assert_eq!(decision["retry"], attempt < 3);
        if attempt == 3 {
            assert_eq!(decision["retry_reason"], "attempt_limit_reached");
        }
    }
    let failed =
        wait_for_completion_event(&mut out_rx, "exhausted", "error", Duration::from_secs(3))
            .await
            .expect("exhausted completion");
    assert!(failed["message"]
        .as_str()
        .is_some_and(|message| message.contains("retrying the turn is safe")));
    assert_eq!(failed["stream_attempts"], 3);
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

#[tokio::test]
async fn out_of_order_function_argument_events_are_provisional() {
    let cases = [
        (
            "function-args-delta",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"delta\":\"{\",\"item_id\":\"fc_unknown\"}\n\n",
        ),
        (
            "function-args-done",
            "data: {\"type\":\"response.function_call_arguments.done\",\"arguments\":\"{}\",\"item_id\":\"fc_unknown\"}\n\n",
        ),
    ];
    for (request_id, event_body) in cases {
        let discarded =
            assert_truncated_observation_is_discarded_and_replayed(request_id, event_body).await;
        assert_eq!(discarded["tool_state_observed"], true);
    }
}

#[tokio::test]
async fn reasoning_output_item_observation_is_provisional() {
    let discarded = assert_truncated_observation_is_discarded_and_replayed(
        "reasoning-item-added",
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[]}}\n\n",
    )
    .await;
    assert_eq!(discarded["native_output_state_observed"], true);
    assert_eq!(discarded["visible_state_observed"], false);
}

#[tokio::test]
async fn empty_text_and_reasoning_observations_are_provisional() {
    let cases = [
        (
            "empty-text-delta",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"\"}\n\n",
        ),
        (
            "empty-reasoning-delta",
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"\",\"item_id\":\"rs_1\"}\n\n",
        ),
        (
            "empty-reasoning-part",
            "data: {\"type\":\"response.reasoning_summary_part.added\",\"summary_index\":0,\"item_id\":\"rs_1\"}\n\n",
        ),
    ];
    for (request_id, event_body) in cases {
        let discarded =
            assert_truncated_observation_is_discarded_and_replayed(request_id, event_body).await;
        assert_eq!(discarded["visible_state_observed"], true);
    }
}

#[tokio::test]
async fn interruption_after_text_discards_and_replays() {
    let body = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n";
    let discarded =
        assert_truncated_observation_is_discarded_and_replayed("partial-text", body).await;
    assert_eq!(discarded["visible_state_observed"], true);
}

#[tokio::test]
async fn interruption_after_buffered_reasoning_discards_and_replays() {
    let body = "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"**Considering recovery\",\"item_id\":\"rs_1\"}\n\n";
    let discarded =
        assert_truncated_observation_is_discarded_and_replayed("partial-reasoning", body).await;
    assert_eq!(discarded["visible_state_observed"], true);
}

#[tokio::test]
async fn interruption_after_tool_call_state_discards_and_replays() {
    let body = "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"inspect\",\"arguments\":\"\"}}\n\n";
    let discarded =
        assert_truncated_observation_is_discarded_and_replayed("partial-tool", body).await;
    assert_eq!(discarded["tool_state_observed"], true);
}

#[tokio::test]
async fn clean_eof_before_completion_is_not_semantic_success() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn(serve_scripted_sse(
        listener,
        (0..3).map(|_| ScriptedSseReply::complete("")).collect(),
        hits.clone(),
    ));
    let base_url = format!("http://{addr}");
    let (in_tx, mut out_rx, loop_handle) =
        start_direct_harness(base_url.clone(), test_responses_client(base_url)).await;

    submit_direct_completion(&in_tx, "clean-eof").await;
    let mut last = None;
    for _ in 0..3 {
        last = wait_for_completion_event(
            &mut out_rx,
            "clean-eof",
            "retry_decision",
            Duration::from_secs(3),
        )
        .await;
    }
    let last = last.expect("final EOF decision");
    assert_eq!(last["failure_kind"], "clean_eof");
    assert_eq!(last["terminal_event_seen"], false);
    assert_eq!(last["retry"], false);
    let failed =
        wait_for_completion_event(&mut out_rx, "clean-eof", "error", Duration::from_secs(3))
            .await
            .expect("EOF terminal error");
    assert!(failed["message"]
        .as_str()
        .is_some_and(|message| message.contains("before a terminal event")));
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

#[tokio::test]
async fn response_completed_wins_over_following_connection_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let body = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"done\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n"
    );
    let server = tokio::spawn(serve_scripted_sse(
        listener,
        vec![ScriptedSseReply::truncated(body)],
        hits.clone(),
    ));
    let base_url = format!("http://{addr}");
    let (in_tx, mut out_rx, loop_handle) =
        start_direct_harness(base_url.clone(), test_responses_client(base_url)).await;

    submit_direct_completion(&in_tx, "completed-before-reset").await;
    let completed = wait_for_completion_event(
        &mut out_rx,
        "completed-before-reset",
        "completed",
        Duration::from_secs(3),
    )
    .await
    .expect("semantic completion");
    assert_eq!(completed["text"], "done");
    assert_eq!(completed["terminal_event_seen"], true);
    assert_eq!(completed["stream_attempts"], 1);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let trailing = drain_for(&mut out_rx, Duration::from_millis(100)).await;
    assert!(!trailing
        .iter()
        .any(|body| { body.get("event").and_then(Value::as_str) == Some("retry_decision") }));

    finish_harness(in_tx, loop_handle).await;
    server.await.expect("server");
}

#[tokio::test]
async fn direct_completion_replays_encrypted_reasoning_before_tool_output() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (request_tx, mut request_rx) = mpsc::channel::<Value>(2);
    let server = tokio::spawn(async move {
        let first_body = concat!(
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"encrypted_content\":\"sealed-plan\",\"summary\":[]}}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"inspect\",\"arguments\":\"{}\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\"}}\n\n",
            "data: [DONE]\n\n"
        );
        let second_body = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"done\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"done\"}]}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r2\"}}\n\n",
            "data: [DONE]\n\n"
        );
        for body in [first_body, second_body] {
            let (mut stream, _) = listener.accept().await.expect("accept");
            request_tx
                .send(read_request_json(&mut stream).await)
                .await
                .expect("capture request");
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("response");
        }
    });

    let args = Arc::new(ServeArgs {
        provider_name: PROVIDER.into(),
        base_url: format!("http://{addr}"),
        stream_retry_timeout_seconds: None,
    });
    let chats = Arc::new(Chats::with_default_model(None));
    let dir = tempfile::tempdir().expect("tempdir");
    let auth = Arc::new(
        AuthStore::load_from_disk(&dir.path().join("auth.json"))
            .await
            .expect("auth store"),
    );
    let _ = auth.apply_auth_set("test-token".into()).await;
    let catalog = Arc::new(ToolCatalog::new());
    catalog
        .register_from(
            "tool-gate",
            ToolCatalog::parse_tools(&serde_json::json!([{
                "name": "inspect", "description": "Inspect", "input_schema": {"type": "object"}
            }])),
        )
        .await;
    let (out_tx, mut out_rx) = mpsc::channel::<Line>(256);
    let ctx = DispatcherContext::new(
        args,
        chats,
        auth,
        catalog,
        Arc::new(test_responses_client(format!("http://{addr}"))),
        out_tx,
    );
    let (in_tx, in_rx) = mpsc::channel::<std::io::Result<Incoming>>(64);
    let loop_handle = tokio::spawn(run_dispatch_loop(ctx, in_rx));

    let user = serde_json::json!({"role":"user","content":"inspect the project"});
    in_tx
        .send(Ok(event_env(
            &kind("completion.request"),
            &[
                ("request_id", Value::String("reasoning-1".into())),
                ("model", Value::String("gpt-5.6-sol".into())),
                ("tools", serde_json::json!(["inspect"])),
                ("messages", serde_json::json!([user.clone()])),
            ],
        )))
        .await
        .expect("first completion");
    let first = wait_for_completion_event(
        &mut out_rx,
        "reasoning-1",
        "completed",
        Duration::from_secs(5),
    )
    .await
    .expect("first completion settles");
    let provider_context = first
        .get("provider_context")
        .cloned()
        .expect("native output artifact");
    assert_eq!(
        provider_context["artifact"]["items"][0]["encrypted_content"],
        "sealed-plan"
    );

    in_tx
        .send(Ok(event_env(
            &kind("completion.request"),
            &[
                ("request_id", Value::String("reasoning-2".into())),
                ("model", Value::String("gpt-5.6-sol".into())),
                ("tools", serde_json::json!(["inspect"])),
                (
                    "messages",
                    serde_json::json!([
                        user,
                        {
                            "role": "assistant",
                            "content": "",
                            "tool_calls": [{
                                "id": "call_1",
                                "name": "inspect",
                                "arguments": {}
                            }],
                            "provider_context": provider_context
                        },
                        {"role":"tool","tool_call_id":"call_1","content":"project details"}
                    ]),
                ),
            ],
        )))
        .await
        .expect("second completion");
    wait_for_completion_event(
        &mut out_rx,
        "reasoning-2",
        "completed",
        Duration::from_secs(5),
    )
    .await
    .expect("second completion settles");

    let _first_request = request_rx.recv().await.expect("first request");
    let second_request = request_rx.recv().await.expect("second request");
    let input = second_request["input"].as_array().expect("Responses input");
    assert_eq!(input.len(), 4);
    assert_eq!(input[0]["type"], "message");
    assert_eq!(input[1]["type"], "reasoning");
    assert_eq!(input[1]["encrypted_content"], "sealed-plan");
    assert_eq!(input[2]["type"], "function_call");
    assert_eq!(input[2]["call_id"], "call_1");
    assert_eq!(input[3]["type"], "function_call_output");
    assert_eq!(input[3]["call_id"], "call_1");

    drop(in_tx);
    server.await.expect("server");
    let _ = tokio::time::timeout(Duration::from_secs(2), loop_handle).await;
}

#[tokio::test]
async fn writer_loss_joins_active_http_task_without_input_traffic() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("request");
        read_request_json(&mut stream).await;
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 1000\r\n\r\n").await.expect("headers");
        started_tx.send(()).expect("started");
        let mut byte = [0];
        let closed = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte))
            .await
            .expect("cancelled read");
        assert!(matches!(closed, Ok(0)) || closed.is_err());
    });
    let (in_tx, out_rx, handle) =
        start_direct_harness(base.clone(), test_responses_client(base)).await;
    submit_direct_completion(&in_tx, "writer-loss").await;
    started_rx.await.expect("active HTTP");
    drop(out_rx);
    let result = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("supervisor exits")
        .expect("joins");
    assert!(matches!(
        result,
        Err(chatgpt_provider::error::ChatgptError::Transport(
            TransportError::WriterClosed
        ))
    ));
    drop(in_tx);
    server.await.expect("reader cancelled and joined");
}

#[tokio::test]
async fn terminal_stdin_fault_joins_active_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("request");
        read_request_json(&mut stream).await;
        started_tx.send(()).expect("started");
        let mut byte = [0];
        let closed = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte))
            .await
            .expect("cancelled read");
        assert!(matches!(closed, Ok(0)) || closed.is_err());
    });
    let (in_tx, _out_rx, handle) =
        start_direct_harness(base.clone(), test_responses_client(base)).await;
    submit_direct_completion(&in_tx, "stdin-fault").await;
    started_rx.await.expect("active request");
    in_tx
        .send(Err(std::io::Error::other("stdin fault")))
        .await
        .expect("stdin fault");
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("teardown")
            .expect("join"),
        Err(chatgpt_provider::error::ChatgptError::Transport(
            TransportError::Io(_)
        ))
    ));
    server.await.expect("HTTP dropped");
}

#[tokio::test]
async fn full_publisher_queue_backpressures_without_losing_required_deltas() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let mut body =
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"x\"}\n\n".repeat(400);
    body.push_str(
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"backpressure\"}}\n\n",
    );
    let server = tokio::spawn(serve_scripted_sse(
        listener,
        vec![ScriptedSseReply::complete(body)],
        Arc::new(AtomicUsize::new(0)),
    ));
    let (in_tx, mut out_rx, handle) =
        start_direct_harness(base.clone(), test_responses_client(base)).await;
    submit_direct_completion(&in_tx, "backpressure").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while out_rx.len() < 256 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("wire queue saturated");
    let mut deltas = 0;
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), out_rx.recv())
            .await
            .expect("output")
            .expect("writer");
        let Some(body) = event_body(&message) else {
            continue;
        };
        match body.get("event").and_then(Value::as_str) {
            Some("text_delta") => deltas += 1,
            Some("completed") => {
                assert_eq!(body["text"], "x".repeat(400));
                break;
            }
            Some("error" | "failed") => panic!("unexpected terminal failure: {body:?}"),
            _ => {}
        }
    }
    assert_eq!(
        deltas, 400,
        "required deltas are not silently dropped by try_send"
    );
    finish_harness(in_tx, handle).await;
    server.await.expect("mock server");
}

/// Writer loss cancels accepted HTTP siblings without further bus input.
/// A parked stdin reader must not delay serve-mode exit after owned work settles.
#[tokio::test]
async fn physical_stdout_loss_cancels_http_and_reaps_with_stdin_open() {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::time::timeout;
    async fn accept_completion(listener: &TcpListener) -> tokio::net::TcpStream {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let count = stream.read(&mut buffer).await.unwrap();
                assert!(count > 0);
                bytes.extend_from_slice(&buffer[..count]);
                let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") else {
                    continue;
                };
                let headers = String::from_utf8_lossy(&bytes[..end]);
                if headers.starts_with("GET ") {
                    assert!(
                        headers.contains("/models") || headers.contains("/usage"),
                        "unexpected local request: {headers}"
                    );
                    let catalog = r#"{"models":[]}"#;
                    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", catalog.len(), catalog).as_bytes()).await.unwrap();
                    break;
                }
                assert!(headers.starts_with("POST "));
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .and_then(|value| value.parse::<usize>().ok())
                    })
                    .unwrap();
                if bytes.len() >= end + 4 + length {
                    let request: Value =
                        serde_json::from_slice(&bytes[end + 4..end + 4 + length]).unwrap();
                    assert_eq!(request["model"], "gpt-test");
                    return stream;
                }
            }
        }
    }
    let wait = Duration::from_secs(10);
    let data = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_chatgpt-provider"))
        .args([
            "--base-url",
            &format!("http://{}", listener.local_addr().unwrap()),
        ])
        .env("NEFOR_DATA_DIR", data.path())
        .env_remove("OPENAI_API_KEY")
        .env_remove("CHATGPT_ACCESS_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    timeout(wait, stdout.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(line.trim_end(), r#"{"ready":true}"#);
    let input = |body: Value| format!("{}\n", serde_json::json!({"from": "engine", "body": body}));
    // auth.set uses a synthetic token without refresh/login; endpoint is loopback only.
    let auth =
        input(serde_json::json!({"kind":"chatgpt.auth.set","token":"offline-fixture-token"}));
    stdin.write_all(auth.as_bytes()).await.unwrap();
    stdin.flush().await.unwrap();
    let (mut models, _) = timeout(wait, listener.accept()).await.unwrap().unwrap();
    let request = timeout(wait, read_request(&mut models)).await.unwrap();
    assert!(
        request.starts_with("GET "),
        "only local catalog fetch: {request}"
    );
    let catalog = r#"{"models":[]}"#;
    models.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", catalog.len(), catalog).as_bytes()).await.unwrap();
    drop(models);
    let body = serde_json::json!({"kind":"chatgpt.completion.request","request_id":"writer-trigger",
        "model":"gpt-test","messages":[{"role":"user","content":"fixture"}]});
    stdin.write_all(input(body).as_bytes()).await.unwrap();
    stdin.flush().await.unwrap();
    let mut trigger = timeout(wait, accept_completion(&listener)).await.unwrap();
    let body = serde_json::json!({"kind":"chatgpt.completion.request","request_id":"pending-sibling",
        "model":"gpt-test","messages":[{"role":"user","content":"fixture"}]});
    stdin.write_all(input(body).as_bytes()).await.unwrap();
    stdin.flush().await.unwrap();
    let mut pending = timeout(wait, accept_completion(&listener)).await.unwrap();
    drop(stdout);
    let sse = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"trigger writer\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"offline-response\"}}\n\ndata: [DONE]\n\n";
    trigger.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}", sse.len(), sse).as_bytes()).await.unwrap();
    let mut cancelled_byte = [0; 1];
    assert_eq!(
        timeout(wait, pending.read(&mut cancelled_byte))
            .await
            .expect("HTTP sibling cancellation before process exit")
            .unwrap(),
        0
    );
    let status = timeout(wait, child.wait())
        .await
        .expect("process exit with stdin held open")
        .unwrap();
    assert!(
        !status.success(),
        "stdout loss cannot be reported as successful shutdown"
    );
    let mut byte = [0; 1];
    assert_eq!(
        timeout(wait, pending.read(&mut byte))
            .await
            .expect("accepted sibling HTTP cancelled")
            .unwrap(),
        0
    );
}
