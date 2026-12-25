//! An agent and the programs of the real providers, over local HTTP: the model asks for a tool,
//! hears its result, and answers. The test plays the service and the tool gate.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::time::timeout;

#[path = "support/example_nodes.rs"]
mod example_nodes;
mod support;

const ECHO: &str = "echo";

/// The config's side of the run, with the provider's plugin for Lua.
struct Config {
    nodes: example_nodes::ExampleNodes,
}

/// An agent's request to a provider, and what the plugin sends its program for it.
type Request = (Map<String, Value>, Map<String, Value>);

impl Config {
    fn new(kind: ProviderKind, data: &Path) -> Self {
        let echo = json!({"name": ECHO, "owner": "test", "description": "Says it again.",
            "parameters": {"type": "object", "properties": {"text": {"type": "string"}}}});
        let nodes = example_nodes::ExampleNodes::new(kind.library(), data, &[echo]);
        Self { nodes }
    }

    /// Hands over a message, and gives the request that follows from it.
    async fn hears(
        &self,
        mag: &mut ChildStdin,
        source: &str,
        body: &Map<String, Value>,
    ) -> Option<Request> {
        let mut asked = None;
        for row in self.nodes.step(source, body) {
            for native in row["delivered"].as_array().into_iter().flatten() {
                let request = object(row["event"]["body"].clone());
                asked = Some((request, object(native.clone())));
            }
            for line in row["to_mag"].as_array().into_iter().flatten() {
                let from = line["from"].as_str().unwrap();
                send_event(mag, from, object(line["body"].clone())).await;
            }
        }
        asked
    }
}

const READ_TIMEOUT: Duration = Duration::from_secs(90);
const SESSION_ID: &str = "providers-e2e";

#[derive(Clone, Copy)]
enum ProviderKind {
    OpenAi,
    ChatGpt,
}

impl ProviderKind {
    fn name(self) -> &'static str {
        match self {
            Self::OpenAi => "openai-e2e",
            Self::ChatGpt => "chatgpt-e2e",
        }
    }

    /// Its library in `plugins/`.
    fn library(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::ChatGpt => "chatgpt",
        }
    }

    fn binary(self) -> &'static str {
        match self {
            Self::OpenAi => "openai-provider",
            Self::ChatGpt => "chatgpt-provider",
        }
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn provider_binaries() -> &'static HashMap<&'static str, PathBuf> {
    static BINARIES: OnceLock<HashMap<&'static str, PathBuf>> = OnceLock::new();
    BINARIES.get_or_init(|| {
        support::require_prepared_binaries(
            "structured_provider_e2e",
            &["mag-plugin", "openai-provider", "chatgpt-provider"],
        )
    })
}

fn example_dir() -> PathBuf {
    repo_root().join("examples/nefor-agent")
}

async fn spawn_mag(data_dir: &Path) -> Child {
    tokio::process::Command::new(
        provider_binaries()
            .get("mag-plugin")
            .expect("mag-plugin is in the declared prerequisite set"),
    )
    .arg("--nodes")
    .arg(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/nefor-agent/nodes/declarations.json"
    ))
    .arg("--tool-gate")
    .arg("tool-gate")
    .env("NEFOR_DATA_DIR", data_dir)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true)
    .spawn()
    .expect("spawn mag-plugin")
}

async fn spawn_provider(kind: ProviderKind, base_url: &str, data_dir: &Path) -> Child {
    let binary = provider_binaries()
        .get(kind.binary())
        .expect("Cargo-built provider binary");
    let mut command = tokio::process::Command::new(binary);
    command
        .arg("--name")
        .arg(kind.name())
        .arg("--base-url")
        .arg(base_url)
        .env("NEFOR_DATA_DIR", data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if matches!(kind, ProviderKind::OpenAi) {
        command
            .arg("--retry-policy")
            .arg(r#"{"max_attempts":8,"max_rounds":1,"backoff_multiplier":2,"initial_delay_ms":500,"max_delay_ms":30000,"round_cooldown_ms":0,"jitter_bps":0,"connect_timeout_ms":10000,"response_headers_timeout_ms":120000,"short_request_timeout_ms":30000}"#);
    }
    command.spawn().expect("spawn provider")
}

async fn read_line(reader: &mut BufReader<ChildStdout>, expecting: &str) -> String {
    let mut line = String::new();
    match timeout(READ_TIMEOUT, reader.read_line(&mut line)).await {
        Ok(Ok(0)) => panic!("plugin stdout closed while expecting {expecting}"),
        Ok(Ok(_)) => line.trim_end().to_owned(),
        Ok(Err(error)) => panic!("read plugin output while expecting {expecting}: {error}"),
        Err(_) => panic!("timed out waiting for {expecting}"),
    }
}

/// The next message body from MAG or a provider; `None` for a line that is not
/// a message (see `support::wire::message_body`).
async fn read_outgoing(
    reader: &mut BufReader<ChildStdout>,
    expecting: &str,
) -> Option<Map<String, Value>> {
    support::wire::message_body(&read_line(reader, expecting).await)
}

/// MAG's first line is `{"ready":true}`; nothing is sent back.
async fn expect_ready(reader: &mut BufReader<ChildStdout>) {
    let ready: Value = serde_json::from_str(&read_line(reader, "MAG ready").await).unwrap();
    assert_eq!(ready, json!({"ready": true}));
}

/// A provider's first line is `{"ready":true}`; nothing is sent back.
async fn expect_provider_ready(reader: &mut BufReader<ChildStdout>) {
    let ready: Value = serde_json::from_str(&read_line(reader, "provider ready").await).unwrap();
    assert_eq!(ready, json!({"ready": true}));
}

async fn write_line(stdin: &mut ChildStdin, line: &str) {
    stdin.write_all(line.as_bytes()).await.expect("write line");
    stdin.write_all(b"\n").await.expect("write newline");
    stdin.flush().await.expect("flush line");
}

/// Send one message to a plugin.
async fn send_event(stdin: &mut ChildStdin, from: &str, body: Map<String, Value>) {
    write_line(stdin, &support::wire::line(from, body)).await;
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().expect("JSON object").clone()
}

async fn next_event(reader: &mut BufReader<ChildStdout>, expecting: &str) -> Map<String, Value> {
    loop {
        if let Some(body) = read_outgoing(reader, expecting).await {
            return body;
        }
    }
}

async fn next_event_of_kind(reader: &mut BufReader<ChildStdout>, kind: &str) -> Map<String, Value> {
    loop {
        let body = next_event(reader, kind).await;
        if body.get("kind").and_then(Value::as_str) == Some(kind) {
            return body;
        }
        if matches!(
            body.get("kind").and_then(Value::as_str),
            Some("mag.error" | "mag.run_failed")
        ) {
            panic!("MAG failed while expecting {kind}: {body:?}");
        }
    }
}

async fn read_http_json(stream: &mut TcpStream) -> (String, Value) {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let count = stream.read(&mut buffer).await.expect("read HTTP request");
        assert!(count > 0, "HTTP request closed before its body arrived");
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
            let request_line = headers.lines().next().expect("request line").to_owned();
            let body = if length == 0 {
                Value::Null
            } else {
                serde_json::from_slice(&bytes[body_start..body_start + length])
                    .expect("HTTP JSON body")
            };
            return (request_line, body);
        }
    }
}

async fn write_sse(stream: &mut TcpStream, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(), body
    );
    stream
        .write_all(response.as_bytes())
        .await
        .expect("write SSE response");
}

/// Asks for the tool first, and then answers.
async fn fake_server(kind: ProviderKind, listener: TcpListener) {
    let mut calls_tool = true;
    loop {
        let (mut stream, _) = listener.accept().await.expect("accept HTTP request");
        let (request_line, request) = read_http_json(&mut stream).await;
        if matches!(kind, ProviderKind::ChatGpt) && !request_line.starts_with("POST /responses ") {
            let body = if request_line.contains(" /models") {
                r#"{"data":[]}"#
            } else if request_line.contains(" /usage") {
                r#"{}"#
            } else {
                r#"{"output":[]}"#
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("models response");
            continue;
        }

        let tools = request["tools"].as_array().expect("native tools");
        assert_eq!(tools.len(), 1);
        assert!(tools[0]["name"] == ECHO || tools[0]["function"]["name"] == ECHO);
        let result_arrived = request.to_string().contains("said again");
        assert_eq!(result_arrived, !calls_tool);
        let arguments = json!({"text": "hello"}).to_string();
        let event = match (kind, calls_tool) {
            (ProviderKind::OpenAi, true) => {
                json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call-1", "type": "function", "function": {"name": ECHO, "arguments": arguments}}]}}]})
            }
            (ProviderKind::ChatGpt, true) => {
                json!({"type": "response.output_item.done", "output_index": 0, "item": {"type": "function_call", "id": "fc-1", "call_id": "call-1", "name": ECHO, "arguments": arguments}})
            }
            (ProviderKind::OpenAi, false) => json!({"choices": [{"delta": {"content": "done"}}]}),
            (ProviderKind::ChatGpt, false) => {
                json!({"type": "response.output_text.delta", "delta": "done"})
            }
        };
        let reason = if calls_tool { "tool_calls" } else { "stop" };
        let end = match kind {
            ProviderKind::OpenAi => json!({"choices": [{"delta": {}, "finish_reason": reason}]}),
            ProviderKind::ChatGpt => {
                json!({"type": "response.completed", "response": {"id": "r", "usage": {"input_tokens": 1, "output_tokens": 1}}})
            }
        };
        let answer = format!("data: {event}\n\ndata: {end}\n\ndata: [DONE]\n\n");
        write_sse(&mut stream, &answer).await;
        if !calls_tool {
            return;
        }
        calls_tool = false;
    }
}

const SOURCE: &str = r#"
import core.types.{Option}
import nefor.{
  >>>, AgentConfig, Compaction, FixedModel, Model, TextAnswer, ToolApprovalPolicy, Toolset, agent, compile_graph,
  source
}
type Task {prompt: String}

compile_graph(source("task", Task {prompt: "say done"}) >>> agent<Task, TextAnswer>("answer", AgentConfig {
  model: Model.Fixed(FixedModel {provider: "PROVIDER", model: "test-model", reasoning_effort: Option.Some("medium")}),
  role: Option.None,
  system: "Do what you are asked to.",
  toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: ["echo"]},
  corrections: 0,
  compaction: Compaction.Never,
}))"#;

async fn load(
    reader: &mut BufReader<ChildStdout>,
    stdin: &mut ChildStdin,
    kind: ProviderKind,
    folder: &Path,
) -> Value {
    let source = SOURCE.replace("PROVIDER", kind.name());
    std::fs::write(folder.join("agent.mag"), source).expect("write the MAG program");
    let roots = [
        mag_checkout::root().join("lib"),
        repo_root().join("mag/lib"),
        example_dir().join("mag/lib"),
    ];
    let load = json!({"kind": "mag.load", "id": "load", "source_dir": folder,
        "module_roots": roots, "entry": "agent.mag"});
    send_event(stdin, "engine", object(load)).await;
    next_event_of_kind(reader, "mag.loaded").await["artifact"].clone()
}

/// The provider's program answers a request, and the agent hears all it says.
async fn answered(
    config: &Config,
    mag: &mut ChildStdin,
    (request, native): Request,
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
) {
    // The program numbers its requests itself, and knows nothing of the agent.
    let native_id = native["request_id"].clone();
    send_event(stdin, "agent", native).await;
    let mut calls = Vec::new();
    loop {
        let Some(mut body) = read_outgoing(stdout, "the provider's answer").await else {
            continue;
        };
        if body.get("request_id") != Some(&native_id) {
            continue;
        }
        let event = body["kind"].clone();
        assert!(event != "failed" && event != "error", "{body:?}");
        if event == "tool_call" {
            calls.push(
                json!({"id": body["id"], "name": body["name"], "arguments": body["arguments"]}),
            );
        }
        if event == "completed" {
            let text = body.get("text").cloned().unwrap_or(json!(""));
            let message = json!({"role": "assistant", "content": text, "tool_calls": calls});
            body.insert("message".into(), message);
        }
        body.insert("kind".into(), json!("conversation.provider.event"));
        for key in ["request_id", "conversation_id", "provider"] {
            body.insert(key.into(), request[key].clone());
        }
        body.insert("event".into(), event.clone());
        config.hears(mag, "provider", &body).await;
        if event == "completed" {
            return;
        }
    }
}

async fn an_agent_uses_a_tool_and_answers(kind: ProviderKind) {
    let temp = tempfile::tempdir().expect("tempdir");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake server");
    let base_url = format!("http://{}", listener.local_addr().expect("server address"));
    let server = tokio::spawn(fake_server(kind, listener));

    let mut mag = spawn_mag(temp.path()).await;
    let mut mag_in = mag.stdin.take().expect("mag stdin");
    let mut mag_out = BufReader::new(mag.stdout.take().expect("mag stdout"));
    expect_ready(&mut mag_out).await;

    let mut provider = spawn_provider(kind, &base_url, temp.path()).await;
    let mut provider_in = provider.stdin.take().expect("provider stdin");
    let mut provider_out = BufReader::new(provider.stdout.take().expect("provider stdout"));
    expect_provider_ready(&mut provider_out).await;
    if matches!(kind, ProviderKind::ChatGpt) {
        send_event(
            &mut provider_in,
            "engine",
            object(json!({"kind": "token.set", "token": "test-token"})),
        )
        .await;
    }

    let artifact = load(&mut mag_out, &mut mag_in, kind, temp.path()).await;
    let execute = json!({"kind": "mag.execute", "id": "execute", "run_id": "run",
        "session_id": SESSION_ID, "principal": "subagent",
        "conversation_id": "conversation", "artifact": artifact});
    send_event(&mut mag_in, "workflows", object(execute)).await;

    let config = Config::new(kind, temp.path());
    let result = loop {
        let body = next_event(&mut mag_out, "the run's result").await;
        assert!(
            body["kind"] != "mag.error" && body["kind"] != "mag.run_failed",
            "{body:?}"
        );
        if body["kind"] == "tool-gate.tool.invoke" {
            assert_eq!(body["args"]["text"], "hello");
            let result = json!({"kind": "tool.result", "id": body["id"], "output": "said again"});
            config
                .hears(&mut mag_in, "tool-gate", &object(result))
                .await;
        }
        if let Some(request) = config.hears(&mut mag_in, "mag", &body).await {
            answered(
                &config,
                &mut mag_in,
                request,
                &mut provider_in,
                &mut provider_out,
            )
            .await;
        }
        if body["kind"] == "mag.run_result" {
            break body;
        }
    };
    assert_eq!(result["status"], "completed");
    let answer = json!({"constructor": "Ok", "value": "done"});
    assert_eq!(result["result"]["value"], answer);

    server.await.expect("fake server");
    mag.kill().await.ok();
    provider.kill().await.ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_with_a_model_behind_openai_chat_completions() {
    an_agent_uses_a_tool_and_answers(ProviderKind::OpenAi).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_with_a_model_behind_chatgpt_responses() {
    an_agent_uses_a_tool_and_answers(ProviderKind::ChatGpt).await;
}

#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
