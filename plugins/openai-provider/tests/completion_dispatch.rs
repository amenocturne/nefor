use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);

/// Send one message to the provider as `{from, body}`.
async fn write_message(stdin: &mut ChildStdin, from: &str, body: Map<String, Value>) {
    let line = json!({"from": from, "body": body}).to_string();
    stdin.write_all(line.as_bytes()).await.expect("write line");
    stdin.write_all(b"\n").await.expect("write newline");
    stdin.flush().await.expect("flush line");
}

/// The next message body the provider wrote.
async fn read_body(reader: &mut BufReader<ChildStdout>) -> Map<String, Value> {
    let mut line = String::new();
    timeout(WAIT, reader.read_line(&mut line))
        .await
        .expect("provider output timeout")
        .expect("read provider output");
    match serde_json::from_str(line.trim_end()).expect("valid provider output") {
        Value::Object(body) => body,
        other => panic!("provider line is not an object: {other}"),
    }
}

async fn spawn_provider(base_url: &str) -> (Child, ChildStdin, BufReader<ChildStdout>) {
    spawn_provider_with_policy(base_url, r#"{"max_attempts":8,"max_rounds":1,"backoff_multiplier":2,"initial_delay_ms":500,"max_delay_ms":30000,"round_cooldown_ms":0,"jitter_bps":0,"response_headers_timeout_ms":120000}"#).await
}

async fn spawn_provider_with_policy(
    base_url: &str,
    policy: &str,
) -> (Child, ChildStdin, BufReader<ChildStdout>) {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_openai-provider"));
    command
        .args([
            "--retry-policy",
            policy,
            "--name",
            "fixture",
            "--base-url",
            base_url,
            "--model",
            "fixture-model",
            "--api-key",
            "offline-fixture-token",
        ])
        .env_remove("OPENAI_PROVIDER_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = {
        // macOS makes a pipe and only then marks it close-on-exec, so a provider
        // another test starts in between would keep this one's stdout open.
        static SPAWNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = SPAWNING.lock().unwrap_or_else(|error| error.into_inner());
        command.spawn().expect("spawn provider")
    };
    let stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
    assert_eq!(
        read_body(&mut stdout).await,
        json!({"ready": true}).as_object().cloned().expect("object")
    );
    (child, stdin, stdout)
}

async fn send_completion(stdin: &mut ChildStdin, request_id: &str, additions: Value) {
    let body = json!({
        "kind": "fixture.completion.request",
        "request_id": request_id,
        "messages": [{"role": "user", "content": "sanitized fixture"}],
        "request_additions": additions,
    })
    .as_object()
    .expect("object")
    .clone();
    write_message(stdin, "test-caller", body).await;
}

async fn send_completion_messages(stdin: &mut ChildStdin, request_id: &str, messages: Value) {
    let body = json!({
        "kind": "fixture.completion.request",
        "request_id": request_id,
        "messages": messages,
    })
    .as_object()
    .expect("object")
    .clone();
    write_message(stdin, "test-caller", body).await;
}

async fn next_completion_event(
    reader: &mut BufReader<ChildStdout>,
    request_id: &str,
) -> Map<String, Value> {
    loop {
        let body = read_body(reader).await;
        if body.get("kind").and_then(Value::as_str) == Some("fixture.completion.event")
            && body.get("request_id").and_then(Value::as_str) == Some(request_id)
        {
            return body;
        }
    }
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
                    .strip_prefix("content-length: ")?
                    .parse::<usize>()
                    .ok()
            })
            .expect("content length");
        let start = header_end + 4;
        if bytes.len() >= start + length {
            return serde_json::from_slice(&bytes[start..start + length]).expect("request JSON");
        }
    }
}

#[tokio::test]
async fn direct_completion_dispatch_preserves_usage_id_and_request_additions() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let request = read_request_json(&mut stream).await;
        assert_eq!(request["metadata"], json!({"fixture": "sanitized"}));
        assert_eq!(request["provider_hint"], "fixture-route");
        let events = concat!(
            "data: {\"id\":\"completion-fixture\",\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\n",
            "data: {\"id\":\"completion-fixture\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"id\":\"completion-fixture\",\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":3,\"total_tokens\":14,\"vendor_detail\":{\"cached\":4}}}\n\n",
            "data: [DONE]\n\n"
        );
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", events.len(), events);
        stream
            .write_all(response.as_bytes())
            .await
            .expect("response");
    });
    let (mut child, mut stdin, mut stdout) = spawn_provider(&format!("http://{addr}")).await;
    send_completion(
        &mut stdin,
        "request-fixture",
        json!({
            "metadata": {"fixture": "sanitized"},
            "provider_hint": "fixture-route"
        }),
    )
    .await;

    let mut events = Vec::new();
    loop {
        let event = next_completion_event(&mut stdout, "request-fixture").await;
        let terminal = event.get("event").and_then(Value::as_str) == Some("completed");
        events.push(event);
        if terminal {
            break;
        }
    }
    server.await.expect("server");
    let usage_events: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "usage")
        .collect();
    assert_eq!(usage_events.len(), 1, "exactly one terminal usage event");
    assert_eq!(usage_events[0]["completion_id"], "completion-fixture");
    assert_eq!(
        usage_events[0]["usage"],
        json!({
            "prompt_tokens": 11,
            "completion_tokens": 3,
            "total_tokens": 14,
            "extensions": {"vendor_detail": {"cached": 4}}
        })
    );
    let completed = events
        .iter()
        .find(|event| event["event"] == "completed")
        .expect("completed");
    assert_eq!(completed["completion_id"], "completion-fixture");
    child.kill().await.expect("kill provider");
}

#[tokio::test]
async fn direct_completion_sends_empty_and_whitespace_tool_results_exactly() {
    for (request_id, content) in [
        ("empty-tool-result", ""),
        ("whitespace-tool-result", " \n\t"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let expected_content = content.to_owned();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let request = read_request_json(&mut stream).await;
            assert_eq!(
                request["messages"],
                json!([
                    {
                        "role": "assistant",
                        "tool_calls": [{
                            "id": "call-1",
                            "type": "function",
                            "function": {"name": "read_file", "arguments": "{\"path\":\"empty.txt\"}"}
                        }]
                    },
                    {"role": "tool", "tool_call_id": "call-1", "content": expected_content}
                ])
            );
            let events = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                events.len(),
                events
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("response");
        });
        let (mut child, mut stdin, mut stdout) = spawn_provider(&format!("http://{addr}")).await;
        send_completion_messages(
            &mut stdin,
            request_id,
            json!([
                {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call-1",
                        "type": "function",
                        "function": {"name": "read_file", "arguments": "{\"path\":\"empty.txt\"}"}
                    }]
                },
                {"role": "tool", "tool_call_id": "call-1", "content": content}
            ]),
        )
        .await;

        loop {
            let event = next_completion_event(&mut stdout, request_id).await;
            if event["event"] == "completed" {
                assert_eq!(event["text"], "done");
                break;
            }
        }
        server.await.expect("server");
        child.kill().await.expect("kill provider");
    }
}

#[tokio::test]
async fn native_reasoning_round_trips_beside_assistant_tool_calls_and_tool_results() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let base_url = format!("http://{addr}");
    let details = json!([
        {"type":"reasoning.text","text":"inspect","index":0,"future":{"kept":true}},
        {"type":"reasoning.encrypted","data":"sealed","index":1}
    ]);
    let provider_context = json!({
        "provider": "fixture",
        "base_url": base_url,
        "model": "fixture-model",
        "format": "openai-chat-reasoning-v1",
        "artifact": {"reasoning_details": details}
    });
    let history = json!([
        {"role":"user","content":"inspect"},
        {
            "role":"assistant",
            "tool_calls":[{
                "id":"call_1",
                "type":"function",
                "function":{"name":"read_file","arguments":"{\"path\":\"/x\"}"}
            }],
            "provider_context": provider_context
        },
        {"role":"tool","tool_call_id":"call_1","content":"contents"}
    ]);

    let expected_details = details.clone();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let request = read_request_json(&mut stream).await;
        assert_eq!(
            request["messages"][0],
            json!({"role":"user","content":"inspect"})
        );
        assert_eq!(
            request["messages"][1],
            json!({
                "role":"assistant",
                "tool_calls":[{
                    "id":"call_1",
                    "type":"function",
                    "function":{"name":"read_file","arguments":"{\"path\":\"/x\"}"}
                }],
                "reasoning_details": expected_details
            })
        );
        assert_eq!(
            request["messages"][2],
            json!({"role":"tool","tool_call_id":"call_1","content":"contents"})
        );
        let events = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_details\":[{\"type\":\"reasoning.text\",\"text\":\"next\",\"index\":0,\"unknown\":7}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", events.len(), events);
        stream
            .write_all(response.as_bytes())
            .await
            .expect("response");
    });

    let (mut child, mut stdin, mut stdout) = spawn_provider(&format!("http://{addr}")).await;
    send_completion_messages(&mut stdin, "continuation", history).await;
    let completed = loop {
        let event = next_completion_event(&mut stdout, "continuation").await;
        if event["event"] == "completed" {
            break event;
        }
    };
    assert_eq!(
        completed["provider_context"],
        json!({
            "provider":"fixture",
            "base_url":base_url,
            "model":"fixture-model",
            "format":"openai-chat-reasoning-v1",
            "artifact":{"reasoning_details":[
                {"type":"reasoning.text","text":"next","index":0,"unknown":7}
            ]}
        })
    );
    server.await.expect("server");
    child.kill().await.expect("kill provider");
}

/// A tool call's arguments reach the completion's `tool_call` event exactly
/// as the upstream streamed them, however the stream cut them: here in the
/// shape OpenRouter uses (name first, then argument fragments beside empty
/// content and reasoning), with the fragments cut inside the `file` value and
/// the HTTP body written in small pieces.
#[tokio::test]
async fn streamed_tool_call_arguments_reach_the_completion_unchanged() {
    let content = include_str!("fixtures/mag_apply_locate_content.mag");
    let arguments = format!(
        r#"{{"file": "locate.mag", "content": {}}}"#,
        serde_json::to_string(content).expect("content")
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    let streamed = arguments.clone();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let request = read_request_json(&mut stream).await;
        assert_eq!(request["stream"], true);
        let chunk = |delta: Value, finish: Value| {
            format!(
                "data: {}\n\n",
                json!({"id":"gen-1","provider":"Upstream","model":"fixture-model",
                    "choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
            )
        };
        let mut events = String::from(": OPENROUTER PROCESSING\n\n");
        events += &chunk(
            json!({"role":"assistant","content":"","reasoning":"Let me use locate.mag.",
                "reasoning_details":[{"type":"reasoning.text","text":"Let me use locate.mag.","index":0}]}),
            Value::Null,
        );
        events += &chunk(
            json!({"role":"assistant","content":"","tool_calls":[{"index":0,"id":"call_1",
                "type":"function","function":{"name":"mag-apply","arguments":""}}]}),
            Value::Null,
        );
        // Cut after `{"file": "`, after `locate`, after `.mag`, then every 9 bytes.
        let cuts = [
            streamed.find("locate").expect("name"),
            streamed.find("locate").expect("name") + "locate".len(),
            streamed.find(".mag").expect("suffix") + ".mag".len(),
        ];
        let mut start = 0;
        let mut fragments = Vec::new();
        for cut in cuts {
            fragments.push(&streamed[start..cut]);
            start = cut;
        }
        let rest = &streamed[start..];
        let mut at = 0;
        while at < rest.len() {
            let mut end = (at + 9).min(rest.len());
            while !rest.is_char_boundary(end) {
                end += 1;
            }
            fragments.push(&rest[at..end]);
            at = end;
        }
        assert_eq!(fragments.concat(), streamed);
        for fragment in fragments {
            events += &chunk(
                json!({"role":"assistant","content":"","tool_calls":[{"index":0,
                    "function":{"arguments":fragment}}]}),
                Value::Null,
            );
        }
        events += &chunk(
            json!({"role":"assistant","content":""}),
            json!("tool_calls"),
        );
        events += "data: {\"id\":\"gen-1\",\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":4,\"total_tokens\":7}}\n\n";
        events += "data: [DONE]\n\n";
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            events.len()
        );
        stream.write_all(head.as_bytes()).await.expect("head");
        for piece in events.as_bytes().chunks(37) {
            stream.write_all(piece).await.expect("piece");
            stream.flush().await.expect("flush");
        }
    });

    let (mut child, mut stdin, mut stdout) = spawn_provider(&format!("http://{addr}")).await;
    send_completion_messages(
        &mut stdin,
        "tool-call",
        json!([{"role":"user","content":"locate the sources"}]),
    )
    .await;
    let mut calls = Vec::new();
    loop {
        let event = next_completion_event(&mut stdout, "tool-call").await;
        match event["event"].as_str() {
            Some("tool_call") => calls.push(event),
            Some("completed") => break,
            Some("failed") | Some("error") => panic!("completion failed: {event:?}"),
            _ => {}
        }
    }
    assert_eq!(calls.len(), 1, "one tool call: {calls:?}");
    assert_eq!(calls[0]["id"], "call_1");
    assert_eq!(calls[0]["name"], "mag-apply");
    assert_eq!(
        calls[0]["arguments"],
        serde_json::from_str::<Value>(&arguments).expect("arguments")
    );
    assert_eq!(calls[0]["arguments"]["file"], "locate.mag");
    server.await.expect("server");
    child.kill().await.expect("kill provider");
}

#[tokio::test]
async fn streamed_reasoning_blocks_survive_the_next_completion_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let expected_details = json!([
        {
            "type":"reasoning.text", "text":"The repo\ncontains evidence.",
            "index":0, "id":"text-a", "format":"provider-v1",
            "signature":"signed-a", "future":{"kept":true}
        },
        {"type":"reasoning.text","text":"A separate block.","index":0,"id":"text-b"},
        {"type":"reasoning.summary","summary":"A summary.\n","index":0,"id":"summary-a"},
        {"type":"reasoning.encrypted","data":"sealed-a","index":0,"unknown":[1,2]},
        {"type":"reasoning.encrypted","data":"sealed-a","index":0,"unknown":[1,2]},
        {"type":"future.reasoning","text":"opaque text","future":{"nested":"kept"}},
        {"type":"reasoning.text","text":"After opaque blocks.","index":0,"id":"text-a"}
    ]);
    let expected_request_details = expected_details.clone();
    let server = tokio::spawn(async move {
        let (mut first, _) = listener.accept().await.expect("accept first completion");
        let request = read_request_json(&mut first).await;
        assert_eq!(request["messages"].as_array().expect("messages").len(), 1);
        let deltas = [
            json!({
                "reasoning":"The", "reasoning_content":"The",
                "reasoning_details":[{
                    "type":"reasoning.text","text":"The","index":0,"id":"text-a",
                    "format":"provider-v1","signature":null,"future":{"kept":true}
                }]
            }),
            json!({
                "reasoning":" repo\n", "reasoning_content":" repo\n",
                "reasoning_details":[{"type":"reasoning.text","text":" repo\n","index":0}]
            }),
            json!({
                "reasoning":"contains evidence.", "reasoning_content":"contains evidence.",
                "reasoning_details":[{"type":"reasoning.text","text":"contains evidence.","index":0}]
            }),
            json!({"reasoning_details":[{"type":"reasoning.text","signature":"signed-a","index":0}]}),
            json!({"reasoning_details":[{"type":"reasoning.text","text":"A separate block.","index":0,"id":"text-b"}]}),
            json!({"reasoning_details":[{"type":"reasoning.summary","summary":"A", "index":0,"id":"summary-a"}]}),
            json!({"reasoning_details":[{"type":"reasoning.summary","summary":" summary.\n","index":0}]}),
            json!({"reasoning_details":[
                {"type":"reasoning.encrypted","data":"sealed-a","index":0,"unknown":[1,2]},
                {"type":"reasoning.encrypted","data":"sealed-a","index":0,"unknown":[1,2]},
                {"type":"future.reasoning","text":"opaque text","future":{"nested":"kept"}}
            ]}),
            json!({"reasoning_details":[{"type":"reasoning.text","text":"After opaque blocks.","index":0,"id":"text-a"}]}),
        ];
        let mut events = deltas
            .into_iter()
            .map(|delta| format!("data: {}\n\n", json!({"choices":[{"delta":delta}]})))
            .collect::<String>();
        events.push_str(&format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{
                "delta":{"tool_calls":[{
                    "index":0,"id":"call_1","type":"function",
                    "function":{"name":"read_file","arguments":"{}"}
                }]},
                "finish_reason":"tool_calls"
            }]})
        ));
        first
            .write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                events.len(), events
            ).as_bytes())
            .await
            .expect("first response");
        drop(first);

        let (mut second, _) = listener.accept().await.expect("accept replay completion");
        let request = read_request_json(&mut second).await;
        let assistant = &request["messages"][1];
        assert_eq!(assistant["reasoning_details"], expected_request_details);
        assert!(assistant.get("reasoning").is_none());
        assert!(assistant.get("reasoning_content").is_none());
        assert_eq!(request["messages"][2]["tool_call_id"], "call_1");
        let events = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":{"content":"done"},"finish_reason":"stop"}]})
        );
        second
            .write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                events.len(), events
            ).as_bytes())
            .await
            .expect("second response");
    });
    let (mut child, mut stdin, mut stdout) = spawn_provider(&format!("http://{addr}")).await;
    let initial = json!({"role":"user","content":"inspect the repository"});
    send_completion_messages(&mut stdin, "first", json!([initial])).await;
    let mut visible_reasoning = String::new();
    let completed = loop {
        let event = next_completion_event(&mut stdout, "first").await;
        if event["event"] == "reasoning_delta" {
            visible_reasoning.push_str(event["text"].as_str().expect("reasoning delta"));
        }
        if event["event"] == "completed" {
            break event;
        }
    };
    assert_eq!(visible_reasoning, "The repo\ncontains evidence.");
    assert_eq!(completed["reasoning"], visible_reasoning);
    assert_eq!(
        completed["provider_context"]["artifact"],
        json!({"reasoning_details":expected_details})
    );
    send_completion_messages(&mut stdin, "replay", json!([
        initial,
        {
            "role":"assistant",
            "tool_calls":[{"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{}"}}],
            "provider_context":completed["provider_context"]
        },
        {"role":"tool","tool_call_id":"call_1","content":"repository evidence"}
    ])).await;
    loop {
        let event = next_completion_event(&mut stdout, "replay").await;
        if event["event"] == "completed" {
            assert_eq!(event["text"], "done");
            break;
        }
    }
    server.await.expect("server");
    child.kill().await.expect("kill provider");
}

#[tokio::test]
async fn plaintext_reasoning_fields_round_trip_without_visible_text_substitution() {
    for field in ["reasoning_content", "reasoning"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let base_url = format!("http://{addr}");
        let history = json!([
            {"role":"user","content":"inspect"},
            {
                "role":"assistant",
                "content":"I will inspect it.",
                "tool_calls":[{
                    "id":"call_1",
                    "type":"function",
                    "function":{"name":"read_file","arguments":"{\"path\":\"/x\"}"}
                }],
                "provider_context":{
                    "provider":"fixture",
                    "base_url":base_url,
                    "model":"fixture-model",
                    "format":"openai-chat-reasoning-v1",
                    "artifact":{(field):"private thought"}
                }
            },
            {"role":"tool","tool_call_id":"call_1","content":"contents"}
        ]);

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let request = read_request_json(&mut stream).await;
            assert_eq!(
                request["messages"],
                json!([
                    {"role":"user","content":"inspect"},
                    {
                        "role":"assistant",
                        "content":"I will inspect it.",
                        "tool_calls":[{
                            "id":"call_1",
                            "type":"function",
                            "function":{"name":"read_file","arguments":"{\"path\":\"/x\"}"}
                        }],
                        (field):"private thought"
                    },
                    {"role":"tool","tool_call_id":"call_1","content":"contents"}
                ])
            );
            let events = format!(
                "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"delta":{(field):"next thought"}}]}),
                json!({"choices":[{"delta":{"content":"done"},"finish_reason":"stop"}]}),
            );
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", events.len(), events);
            stream
                .write_all(response.as_bytes())
                .await
                .expect("response");
        });

        let (mut child, mut stdin, mut stdout) = spawn_provider(&format!("http://{addr}")).await;
        send_completion_messages(&mut stdin, "plaintext-continuation", history).await;
        let completed = loop {
            let event = next_completion_event(&mut stdout, "plaintext-continuation").await;
            if event["event"] == "completed" {
                break event;
            }
        };
        assert_eq!(completed["text"], "done");
        assert_eq!(completed["reasoning"], "next thought");
        assert_eq!(
            completed["provider_context"],
            json!({
                "provider":"fixture",
                "base_url":base_url,
                "model":"fixture-model",
                "format":"openai-chat-reasoning-v1",
                "artifact":{(field):"next thought"}
            })
        );
        server.await.expect("server");
        child.kill().await.expect("kill provider");
    }
}

#[tokio::test]
async fn incompatible_context_is_ignored_and_malformed_compatible_context_fails() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let base_url = format!("http://{addr}");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let request = read_request_json(&mut stream).await;
        for index in 1..=5 {
            assert!(request["messages"][index]
                .get("reasoning_details")
                .is_none());
        }
        let events = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", events.len(), events);
        stream
            .write_all(response.as_bytes())
            .await
            .expect("response");
    });
    let (mut child, mut stdin, mut stdout) = spawn_provider(&format!("http://{addr}")).await;
    send_completion_messages(
        &mut stdin,
        "foreign",
        json!([
            {"role":"user","content":"go"},
            {"role":"assistant","content":"foreign provider","provider_context":{
                "provider":"other","base_url":base_url,"model":"fixture-model",
                "format":"openai-chat-reasoning-v1",
                "artifact":{"reasoning_details":[{"type":"opaque"}]}
            }},
            {"role":"assistant","content":"missing model","provider_context":{
                "provider":"fixture","base_url":base_url,
                "format":"openai-chat-reasoning-v1",
                "artifact":{"reasoning_details":[{"type":"opaque"}]}
            }},
            {"role":"assistant","content":"different model","provider_context":{
                "provider":"fixture","base_url":base_url,"model":"other-model",
                "format":"openai-chat-reasoning-v1",
                "artifact":{"reasoning_details":[{"type":"opaque"}]}
            }},
            {"role":"assistant","content":"different endpoint","provider_context":{
                "provider":"fixture","base_url":"https://other.invalid","model":"fixture-model",
                "format":"openai-chat-reasoning-v1",
                "artifact":{"reasoning_details":[{"type":"opaque"}]}
            }},
            {"role":"assistant","content":"missing endpoint","provider_context":{
                "provider":"fixture","model":"fixture-model",
                "format":"openai-chat-reasoning-v1",
                "artifact":{"reasoning_details":[{"type":"opaque"}]}
            }}
        ]),
    )
    .await;
    loop {
        if next_completion_event(&mut stdout, "foreign").await["event"] == "completed" {
            break;
        }
    }
    server.await.expect("server");

    send_completion_messages(
        &mut stdin,
        "malformed",
        json!([
            {"role":"user","content":"go"},
            {"role":"assistant","content":"prior","provider_context":{
                "provider":"fixture","base_url":base_url,"model":"fixture-model",
                "format":"openai-chat-reasoning-v1",
                "artifact":{"reasoning_details":["bad"]}
            }}
        ]),
    )
    .await;
    let error = next_completion_event(&mut stdout, "malformed").await;
    assert_eq!(error["event"], "error");
    assert!(error["message"]
        .as_str()
        .is_some_and(|message| message.contains("entries must be objects")));
    child.kill().await.expect("kill provider");
}

#[tokio::test]
async fn invalid_or_colliding_request_additions_fail_without_reaching_upstream() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (mut child, mut stdin, mut stdout) = spawn_provider(&format!("http://{addr}")).await;

    send_completion(&mut stdin, "non-object", json!(["not", "an", "object"])).await;
    let invalid = next_completion_event(&mut stdout, "non-object").await;
    assert_eq!(invalid["event"], "error");
    assert!(invalid["message"]
        .as_str()
        .is_some_and(|message| message.contains("must be an object")));

    send_completion(&mut stdin, "collision", json!({"model": "replacement"})).await;
    let collision = next_completion_event(&mut stdout, "collision").await;
    assert_eq!(collision["event"], "error");
    assert!(collision["message"]
        .as_str()
        .is_some_and(|message| message.contains("collides with canonical field `model`")));

    assert!(
        timeout(Duration::from_millis(200), listener.accept())
            .await
            .is_err(),
        "invalid additions must fail before HTTP dispatch"
    );
    child.kill().await.expect("kill provider");
}

#[tokio::test]
async fn terminal_stdin_fault_cancels_accepted_http_work_and_exits() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (mut child, mut stdin, mut stdout) = spawn_provider(&format!("http://{addr}")).await;
    send_completion_messages(
        &mut stdin,
        "accepted-before-fault",
        json!([{"role":"user","content":"answer"}]),
    )
    .await;
    let (mut connection, _) = timeout(WAIT, listener.accept())
        .await
        .expect("accepted HTTP")
        .expect("accept");
    read_request_json(&mut connection).await;
    stdin.write_all(&[0xff, b'\n']).await.expect("fault");
    stdin.flush().await.expect("flush");
    let status = timeout(WAIT, child.wait())
        .await
        .expect("provider teardown")
        .expect("wait");
    assert!(
        !status.success(),
        "terminal stdin fault is local failure, not success"
    );
    let mut byte = [0; 1];
    assert_eq!(
        timeout(WAIT, connection.read(&mut byte))
            .await
            .expect("network cancelled")
            .expect("read"),
        0
    );
    let mut remainder = String::new();
    stdout
        .read_to_string(&mut remainder)
        .await
        .expect("output EOF");
    assert!(!remainder.contains("\"event\":\"completed\""));
    assert!(
        !remainder.contains("\"event\":\"error\""),
        "lost transport does not invent terminal"
    );
}

#[tokio::test]
async fn stdout_loss_without_new_bus_traffic_cancels_sibling_http_work() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (mut child, mut stdin, stdout) = spawn_provider(&format!("http://{addr}")).await;
    send_completion_messages(
        &mut stdin,
        "writer-trigger",
        json!([{"role":"user","content":"answer"}]),
    )
    .await;
    let (mut trigger, _) = timeout(WAIT, listener.accept())
        .await
        .expect("accept trigger")
        .expect("accept");
    read_request_json(&mut trigger).await;
    send_completion_messages(
        &mut stdin,
        "pending-sibling",
        json!([{"role":"user","content":"answer"}]),
    )
    .await;
    let (mut pending, _) = timeout(WAIT, listener.accept())
        .await
        .expect("accept sibling")
        .expect("accept");
    read_request_json(&mut pending).await;
    drop(stdout);
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"trigger writer\"}}]}\n\n";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );
    trigger
        .write_all(response.as_bytes())
        .await
        .expect("response");
    let status = timeout(WAIT, child.wait())
        .await
        .expect("idle writer supervision")
        .expect("wait");
    assert!(!status.success());
    let mut byte = [0; 1];
    assert_eq!(
        timeout(WAIT, pending.read(&mut byte))
            .await
            .expect("pending network cancelled")
            .expect("read"),
        0
    );
}

#[tokio::test]
async fn request_scoped_completion_reports_safe_retry_counters_and_exhaustion() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..4 {
            let (mut socket, _) = listener.accept().await.expect("retry request");
            requests.push(read_request_json(&mut socket).await);
            let body = r#"{"error":"private-body-must-not-appear-in-notice"}"#;
            let response = format!("HTTP/1.1 429 Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            socket.write_all(response.as_bytes()).await.expect("429");
        }
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "finite budget must not send a fifth request"
        );
        requests
    });
    let policy = r#"{"max_attempts":2,"max_rounds":2,"backoff_multiplier":2,"initial_delay_ms":0,"max_delay_ms":0,"round_cooldown_ms":0,"jitter_bps":0,"response_headers_timeout_ms":120000}"#;
    let (mut child, mut stdin, mut stdout) =
        spawn_provider_with_policy(&format!("http://{addr}"), policy).await;
    send_completion_messages(&mut stdin, "retry-request", json!([
            {"role":"assistant","tool_calls":[{"id":"completed-tool","type":"function","function":{"name":"read_file","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"completed-tool","content":"already completed"}
        ])).await;
    let mut progress = Vec::new();
    let terminal = loop {
        let body = read_body(&mut stdout).await;
        if body["kind"] == "fixture.completion.event" && body["request_id"] == "retry-request" {
            if body["event"] == "retry" {
                progress.push(body.clone());
            }
            if body["event"] == "error" {
                break body.clone();
            }
        }
    };
    assert_eq!(progress.len(), 3);
    for (notice, (round, attempt, next_round, next_attempt, phase, consumed)) in
        progress.iter().zip([
            (1, 1, 1, 2, "attempt", 1),
            (1, 2, 2, 1, "round", 2),
            (2, 1, 2, 2, "attempt", 3),
        ])
    {
        assert_eq!(notice["phase"], phase);
        assert_eq!(notice["round"], round);
        assert_eq!(notice["attempt"], attempt);
        assert_eq!(notice["max_rounds"], 2);
        assert_eq!(notice["max_attempts"], 2);
        assert_eq!(notice["next_round"], next_round);
        assert_eq!(notice["next_attempt"], next_attempt);
        assert_eq!(notice["total_attempts"], consumed);
        assert_eq!(notice["category"], "rate_limit");
        assert_eq!(notice["status"], 429);
        assert_eq!(notice["delay_ms"], 0);
        assert!(notice.get("max_retries").is_none());
        assert!(!notice["message"].as_str().unwrap().contains("private-body"));
        assert!(notice["message"]
            .as_str()
            .unwrap()
            .contains(&format!("round {round}/2")));
        assert!(notice["message"]
            .as_str()
            .unwrap()
            .contains(&format!("attempt {attempt}/2")));
    }
    assert_eq!(
        terminal["retry"],
        json!({"reason":"rounds_exhausted","round":2,"max_rounds":2,"attempt":2,"max_attempts":2,"total_attempts":4,"category":"rate_limit","status":429})
    );
    assert!(!terminal["message"]
        .as_str()
        .unwrap()
        .contains("private-body"));
    let requests = server.await.expect("server");
    assert!(
        requests.iter().all(|request| request == &requests[0]),
        "transport retry never rebuilds history or reexecutes completed tools"
    );
    assert_eq!(requests[0]["messages"][1]["content"], "already completed");
    child.kill().await.expect("stop provider");
}

#[tokio::test]
async fn persistent_429_native_process_exhausts_at_48_sends_with_one_error_event() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..48 {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request_json(&mut socket).await;
            socket
                .write_all(
                    b"HTTP/1.1 429 Fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        }
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "no49thsend"
        );
    });
    // Timing and selected jitter bounds are independently covered under virtual
    // time; this process witness checks the same8x6 send budget without sleeping.
    let policy = r#"{"max_attempts":8,"max_rounds":6,"backoff_multiplier":2,"initial_delay_ms":0,"max_delay_ms":0,"round_cooldown_ms":0,"jitter_bps":0,"response_headers_timeout_ms":120000}"#;
    let (mut child, mut stdin, mut stdout) =
        spawn_provider_with_policy(&format!("http://{addr}"), policy).await;
    send_completion_messages(
        &mut stdin,
        "exhaust48",
        json!([{"role":"user","content":"fixture"}]),
    )
    .await;
    let mut notices = Vec::new();
    let terminal = loop {
        let body = read_body(&mut stdout).await;
        if body["kind"] == "fixture.completion.event" && body["request_id"] == "exhaust48" {
            match body["event"].as_str().unwrap() {
                "retry" => notices.push(body.clone()),
                "error" => break body.clone(),
                unexpected => panic!("unexpected semantic or terminal event: {unexpected}"),
            }
        }
    };
    assert_eq!(notices.len(), 47);
    assert_eq!(notices.iter().filter(|p| p["phase"] == "round").count(), 5);
    assert_eq!(terminal["retry"]["total_attempts"], 48);
    assert_eq!(terminal["retry"]["round"], 6);
    assert_eq!(terminal["retry"]["attempt"], 8);
    assert_eq!(terminal["retry"]["reason"], "rounds_exhausted");
    server.await.unwrap();
    assert!(
        timeout(Duration::from_millis(100), read_body(&mut stdout))
            .await
            .is_err(),
        "one terminal and no late notices"
    );
    child.kill().await.unwrap();
}

// The same native executable consumes each policy encoded by the shipped Lua helper.
#[tokio::test]
async fn lua_multiplier_changes_native_retry_progress() {
    use mlua::LuaSerdeExt;
    for (multiplier, expected) in [
        (1.0, vec![20, 20, 20]),
        (1.5, vec![20, 30, 45]),
        (3.0, vec![20, 60, 180]),
    ] {
        let lua = mlua::Lua::new();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        lua.globals()
            .get::<mlua::Table>("package")
            .unwrap()
            .set(
                "path",
                format!(
                    "{0}/lua/?/init.lua;{0}/../../lua/?.lua;{0}/../../lua/?/init.lua",
                    root.display()
                ),
            )
            .unwrap();
        let json = lua.create_table().unwrap();
        json.set(
            "encode",
            lua.create_function(|lua, value: mlua::Value| {
                let value: Value = lua.from_value(value)?;
                serde_json::to_string(&value).map_err(mlua::Error::external)
            })
            .unwrap(),
        )
        .unwrap();
        let nefor = lua.create_table().unwrap();
        nefor.set("json", json).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        lua.globals().set("multiplier", multiplier).unwrap();
        let args: Vec<String> = lua
            .from_value(
                lua.load(
                    r#"
            return require("openai-provider").retry_args({max_attempts=4,max_rounds=1,
                backoff_multiplier=multiplier,initial_delay_ms=20,max_delay_ms=1000,
                round_cooldown_ms=0,jitter_bps=0,response_headers_timeout_ms=1000})
        "#,
                )
                .eval()
                .unwrap(),
            )
            .unwrap();
        assert_eq!(args[0], "--retry-policy");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                read_request_json(&mut socket).await;
                socket
                    .write_all(
                        b"HTTP/1.1 429 Fixture\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )
                    .await
                    .unwrap();
            }
        });
        let (mut child, mut stdin, mut stdout) =
            spawn_provider_with_policy(&format!("http://{addr}"), &args[1]).await;
        send_completion_messages(
            &mut stdin,
            "multiplier",
            json!([{ "role":"user", "content":"same request" }]),
        )
        .await;
        let mut delays = Vec::new();
        loop {
            let body = read_body(&mut stdout).await;
            if body["kind"] == "fixture.completion.event" {
                if body["event"] == "retry" {
                    delays.push(body["delay_ms"].as_u64().unwrap());
                }
                if body["event"] == "error" {
                    break;
                }
            }
        }
        assert_eq!(delays, expected, "Lua multiplier {multiplier}");
        server.await.unwrap();
        child.kill().await.unwrap();
    }
}

#[tokio::test]
async fn native_eof_is_bounded_before_output_and_never_publishes_unfinished_tools() {
    for semantic in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            for _ in 0..if semantic { 1 } else { 3 } {
                let (mut stream, _) = listener.accept().await.expect("request");
                read_request_json(&mut stream).await;
                let body = if semantic {
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"effect\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{}\"}}]}}]}\n\n"
                } else {
                    ": keepalive\n\n"
                };
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                stream
                    .write_all(response.as_bytes())
                    .await
                    .expect("response");
            }
            assert!(
                timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err(),
                "no extra send"
            );
        });
        let policy = r#"{"max_attempts":3,"max_rounds":6,"backoff_multiplier":2,"initial_delay_ms":0,"max_delay_ms":0,"round_cooldown_ms":0,"jitter_bps":0,"response_headers_timeout_ms":120000}"#;
        let (mut child, mut stdin, mut stdout) =
            spawn_provider_with_policy(&format!("http://{addr}"), policy).await;
        send_completion_messages(
            &mut stdin,
            "eof",
            json!([{"role":"user","content":"fixture"}]),
        )
        .await;
        let mut retries = 0;
        let terminal = loop {
            let event = next_completion_event(&mut stdout, "eof").await;
            match event["event"].as_str().expect("event") {
                "retry" => retries += 1,
                "error" => break event,
                other => panic!("unfinished completion cannot publish {other}"),
            }
        };
        assert_eq!(retries, if semantic { 0 } else { 2 });
        if semantic {
            assert!(
                terminal.get("retry").is_none(),
                "semantic loss is not exhaustion"
            );
        } else {
            assert_eq!(terminal["retry"]["total_attempts"], 3);
        }
        server.await.expect("bounded transport");
        assert!(
            timeout(Duration::from_millis(100), read_body(&mut stdout))
                .await
                .is_err(),
            "one terminal event"
        );
        child.kill().await.expect("stop fixture");
    }
}

async fn local_provider() -> (TcpListener, Child, ChildStdin, BufReader<ChildStdout>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (child, stdin, mut stdout) = spawn_provider(&format!("http://{addr}")).await;
    timeout(Duration::from_secs(5), async {
        while read_body(&mut stdout)
            .await
            .get("kind")
            .and_then(Value::as_str)
            != Some("fixture.auth.status")
        {}
    })
    .await
    .expect("provider startup");
    (listener, child, stdin, stdout)
}

async fn accept_request(listener: &TcpListener) -> (tokio::net::TcpStream, Value) {
    timeout(Duration::from_secs(5), async {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let request = read_request_json(&mut socket).await;
        (socket, request)
    })
    .await
    .expect("upstream request")
}

async fn expect_event(
    stdout: &mut BufReader<ChildStdout>,
    id: &str,
    event: &str,
) -> Map<String, Value> {
    let body = timeout(Duration::from_secs(5), read_body(stdout))
        .await
        .expect("expected completion event");
    assert_eq!(body["kind"], "fixture.completion.event", "{body:?}");
    assert_eq!(body["request_id"], id, "{body:?}");
    assert_eq!(body["event"], event, "{body:?}");
    body
}

async fn expect_clean_exit(
    mut child: Child,
    stdin: ChildStdin,
    mut stdout: BufReader<ChildStdout>,
) {
    drop(stdin);
    let last = read_body(&mut stdout).await;
    assert_eq!(
        last["kind"], "fixture.goodbye",
        "unexpected output: {last:?}"
    );
    assert!(timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("exit timeout")
        .expect("wait")
        .success());
}

const SSE_HEADERS: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
const SSE_END: &str = concat!(
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":17,\"completion_tokens\":9,\"total_tokens\":26}}\n\n",
    "data: [DONE]\n\n"
);

async fn send_delta(socket: &mut tokio::net::TcpStream, text: &str) {
    let data = json!({"choices":[{"delta":{"content":text}}]});
    socket
        .write_all(format!("data: {data}\n\n").as_bytes())
        .await
        .expect("delta");
}

async fn expect_success(stdout: &mut BufReader<ChildStdout>, id: &str, text: &str) {
    let usage = expect_event(stdout, id, "usage").await;
    assert_eq!(usage["usage"]["prompt_tokens"], 17);
    assert_eq!(usage["usage"]["completion_tokens"], 9);
    let completed = expect_event(stdout, id, "completed").await;
    assert_eq!(completed["text"], text);
    assert_eq!(completed["finish_reason"], "stop");
}

#[tokio::test]
async fn midstream_cancel_closes_only_the_target_socket_without_a_terminal_event() {
    let (listener, child, mut stdin, mut stdout) = local_provider().await;
    send_completion(&mut stdin, "target", json!({})).await;
    let (mut target, _) = accept_request(&listener).await;
    send_completion(&mut stdin, "sibling", json!({})).await;
    let (mut sibling, _) = accept_request(&listener).await;
    target.write_all(SSE_HEADERS.as_bytes()).await.unwrap();
    sibling.write_all(SSE_HEADERS.as_bytes()).await.unwrap();

    for (socket, id, text) in [
        (&mut target, "target", "part"),
        (&mut sibling, "sibling", "hel"),
    ] {
        send_delta(socket, text).await;
        assert_eq!(
            expect_event(&mut stdout, id, "text_delta").await["text"],
            text
        );
    }
    let cancel = |id: &str| {
        json!({"kind":"fixture.completion.cancel", "request_id":id})
            .as_object()
            .unwrap()
            .clone()
    };
    write_message(&mut stdin, "test-caller", cancel("unknown")).await;
    send_delta(&mut target, "ial").await;
    assert_eq!(
        expect_event(&mut stdout, "target", "text_delta").await["text"],
        "ial"
    );
    write_message(&mut stdin, "test-caller", cancel("target")).await;
    let mut byte = [0; 1];
    assert_eq!(
        timeout(Duration::from_millis(600), target.read(&mut byte))
            .await
            .expect("cancel must close stalled stream")
            .unwrap(),
        0
    );

    send_delta(&mut sibling, "lo").await;
    sibling.write_all(SSE_END.as_bytes()).await.unwrap();
    drop(sibling);
    assert_eq!(
        expect_event(&mut stdout, "sibling", "text_delta").await["text"],
        "lo"
    );
    expect_success(&mut stdout, "sibling", "hello").await;
    expect_clean_exit(child, stdin, stdout).await;
}

#[tokio::test]
async fn direct_tool_projection_and_extra_tools_are_request_local() {
    let (listener, child, mut stdin, mut stdout) = local_provider().await;
    let selected =
        json!({"name":"read_file", "description":"Read", "parameters":{"type":"object"}});
    let excluded =
        json!({"name":"write_file", "description":"Write", "parameters":{"type":"object"}});
    let extra = json!({"type":"function", "function":{"name":"finalize", "description":"Finish", "parameters":{"type":"object"}}});
    for id in ["selected", "plain"] {
        let mut body = json!({"kind":"fixture.completion.request", "request_id":id,
            "messages":[{"role":"user", "content":id}], "tools":["read_file"]});
        if id == "selected" {
            body["tool_specs"] = json!([excluded, selected]);
            body["extra_tools"] = json!([extra]);
        }
        write_message(&mut stdin, "test-caller", body.as_object().unwrap().clone()).await;
        let (mut socket, request) = accept_request(&listener).await;
        if id == "selected" {
            assert_eq!(
                request["tools"],
                json!([{"type":"function", "function":selected}, extra])
            );
        } else {
            assert!(request.get("tools").is_none(), "leaked tools: {request}");
        }
        socket.write_all(SSE_HEADERS.as_bytes()).await.unwrap();
        send_delta(&mut socket, "answer").await;
        socket.write_all(SSE_END.as_bytes()).await.unwrap();
        drop(socket);
        assert_eq!(
            expect_event(&mut stdout, id, "text_delta").await["text"],
            "answer"
        );
        expect_success(&mut stdout, id, "answer").await;
    }
    expect_clean_exit(child, stdin, stdout).await;
}

#[tokio::test]
async fn direct_http_failure_emits_only_a_correlated_error() {
    let (listener, child, mut stdin, mut stdout) = local_provider().await;
    send_completion(&mut stdin, "invalid", json!({})).await;
    let (mut socket, _) = accept_request(&listener).await;
    let body = r#"{"error":{"message":"Input is a zero-length, empty document"}}"#;
    let response = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    socket.write_all(response.as_bytes()).await.unwrap();
    drop(socket);
    let error = expect_event(&mut stdout, "invalid", "error").await;
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("400") && message.contains("Input is a zero-length"),
        "{message}"
    );
    expect_clean_exit(child, stdin, stdout).await;
}
