//! Canonical MAG → conversation-manager → tool-gate regression.
//!
//! This routes a real MAG process over its JSON lines, a real tool-gate
//! process over NCP, and a real basic-tools process over its JSON lines. The
//! harness plays the provider behind conversation-manager's generic relay: the
//! first response calls the shipped `read_file` tool and the second returns the
//! structured final answer after observing the real file contents. It also
//! plays the Lua basic-tools tool source: it advertises the Lua-owned tool
//! definitions (the fixture `tests/lua/tool/capability_tools_test.lua` proves
//! equal to `libs.basic-tools`) and turns the gate's forwarded invocation into
//! a real basic-tools request line. Provider native request/HTTP
//! lowering is covered by the provider-owned suites.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::time::timeout;

#[path = "support/canonical_conversation.rs"]
mod canonical_conversation;
#[path = "support/canonical_conversation_service.rs"]
mod canonical_conversation_service;
#[path = "support/stock_turn.rs"]
mod stock_turn;
mod support;

struct Peer {
    canonical: canonical_conversation_service::CanonicalConversation,
    stock: stock_turn::StockTurn,
    facts: Vec<Value>,
}

impl Peer {
    fn new(specs: &[Value]) -> Self {
        let canonical =
            canonical_conversation_service::CanonicalConversation::new("openai-provider");
        let stock = stock_turn::StockTurn::new(&canonical, specs);
        Self {
            canonical,
            stock,
            facts: Vec::new(),
        }
    }

    async fn step(
        &mut self,
        stdin: &mut ChildStdin,
        from: &str,
        body: &Map<String, Value>,
    ) -> Option<Map<String, Value>> {
        let mut thin = None;
        for row in self.stock.step(&self.canonical, from, body) {
            if let Some(append) = row.get("private_append") {
                self.facts.push(append["fact"].clone());
            }
            let event = &row["event"]["body"];
            match event["kind"].as_str() {
                Some("conversation.provider.invoke.request") => {
                    assert!(thin.replace(object(event.clone())).is_none());
                }
                Some("conversation.fact.append") => self.facts.push(event["fact"].clone()),
                Some(kind) if kind.ends_with(".tool.invoke") || kind == "tool.invoke" => {
                    panic!("stock actor bypassed the graph: {event}");
                }
                _ => {}
            }
            for native in row["delivered"].as_array().into_iter().flatten() {
                assert!(self
                    .canonical
                    .native_request
                    .replace(object(native.clone()))
                    .is_none());
            }
            if let Some(done) = row.get("done") {
                send(
                    stdin,
                    done["from"].as_str().unwrap(),
                    object(done["body"].clone()),
                )
                .await;
            }
        }
        thin
    }

    async fn reply(
        &mut self,
        stdin: &mut ChildStdin,
        request: &Map<String, Value>,
        mut body: Value,
    ) {
        body["conversation_id"] = request["conversation_id"].clone();
        body["request_id"] = request["request_id"].clone();
        body["provider"] = request["provider"].clone();
        body["kind"] = json!("conversation.provider.event");
        assert!(self
            .step(stdin, "conversation-manager", body.as_object().unwrap())
            .await
            .is_none());
    }
}

const READ_TIMEOUT: Duration = Duration::from_secs(90);
const PROVIDER: &str = "chatgpt-tools-e2e";
const FIXTURE_CONTENT: &str = "content from shipped basic-tools";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn prepared_binaries() -> &'static HashMap<&'static str, PathBuf> {
    static BINARIES: OnceLock<HashMap<&'static str, PathBuf>> = OnceLock::new();
    BINARIES.get_or_init(|| {
        support::require_prepared_binaries(
            "chatgpt_tools_e2e",
            &["mag-plugin", "tool-gate", "basic-tools"],
        )
    })
}

fn prepared_binary(name: &str) -> &PathBuf {
    prepared_binaries()
        .get(name)
        .unwrap_or_else(|| panic!("{name} is in the declared prerequisite set"))
}

async fn spawn_mag(data_dir: &Path) -> Child {
    tokio::process::Command::new(prepared_binary("mag-plugin"))
        .arg("--nodes")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/nefor-agent/runtime/mag-nodes.json"
        ))
        .arg("--kernel")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lua/mag-kernel/work-host.lua"))
        .arg("--tool-gate")
        .arg("tool-gate")
        .env("NEFOR_DATA_DIR", data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn MAG")
}

async fn spawn_tool_gate() -> Child {
    tokio::process::Command::new(prepared_binary("tool-gate"))
        .arg("--deny")
        .arg("write_file")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn tool gate")
}

async fn spawn_basic_tools() -> Child {
    tokio::process::Command::new(prepared_binary("basic-tools"))
        .arg("--read-file-max-bytes")
        .arg("32768")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn basic-tools")
}

/// The next message body from MAG or the tool-gate; `None` for a line that is
/// not a message (see `support::wire::message_body`).
async fn outgoing(
    reader: &mut BufReader<ChildStdout>,
    expecting: &str,
) -> Option<Map<String, Value>> {
    let mut line = String::new();
    match timeout(READ_TIMEOUT, reader.read_line(&mut line)).await {
        Ok(Ok(0)) => panic!("plugin closed while expecting {expecting}"),
        Ok(Ok(_)) => support::wire::message_body(line.trim_end()),
        Ok(Err(error)) => panic!("read {expecting}: {error}"),
        Err(_) => panic!("timed out waiting for {expecting}"),
    }
}

async fn json_line(reader: &mut BufReader<ChildStdout>, expecting: &str) -> Value {
    let mut line = String::new();
    match timeout(READ_TIMEOUT, reader.read_line(&mut line)).await {
        Ok(Ok(0)) => panic!("plugin closed while expecting {expecting}"),
        Ok(Ok(_)) => serde_json::from_str(&line).expect("parse output line"),
        Ok(Err(error)) => panic!("read {expecting}: {error}"),
        Err(_) => panic!("timed out waiting for {expecting}"),
    }
}

async fn expect_denial_without_source_invocation(
    reader: &mut BufReader<ChildStdout>,
    blocked_id: &str,
) -> Map<String, Value> {
    loop {
        let Some(body) = outgoing(reader, "correlated gate denial").await else {
            continue;
        };
        let kind = body.get("kind").and_then(Value::as_str);
        if kind
            .is_some_and(|kind| kind.ends_with(".tool.invoke") || kind.ends_with(".tool.prepare"))
        {
            panic!("blocked invocation reached a source: {body:?}");
        }
        if kind == Some("tool.result") && body.get("id").and_then(Value::as_str) == Some(blocked_id)
        {
            return body;
        }
    }
}

async fn write_line(stdin: &mut ChildStdin, line: &str) {
    stdin.write_all(line.as_bytes()).await.expect("write");
    stdin.write_all(b"\n").await.expect("newline");
    stdin.flush().await.expect("flush");
}

/// MAG's first line is `{"ready":true}`; nothing is sent back.
async fn expect_ready(reader: &mut BufReader<ChildStdout>) {
    assert_eq!(json_line(reader, "MAG ready").await, json!({"ready": true}));
}

/// The tool-gate still speaks NCP: answer its `ready` with `ready_ok`.
async fn ncp_handshake(reader: &mut BufReader<ChildStdout>, stdin: &mut ChildStdin) {
    let ready = json_line(reader, "tool-gate ready").await;
    assert!(support::wire::is_ncp_ready(&ready.to_string()), "{ready}");
    write_line(stdin, &support::wire::ncp_ready_ok()).await;
}

/// Send one message to MAG.
async fn send(stdin: &mut ChildStdin, from: &str, body: Map<String, Value>) {
    write_line(stdin, &support::wire::mag_line(from, body)).await;
}

/// Send one NCP event to the tool-gate.
async fn send_gate(stdin: &mut ChildStdin, from: &str, body: Map<String, Value>) {
    write_line(stdin, &support::wire::ncp_event(from, body)).await;
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

async fn next_mag_kind(
    reader: &mut BufReader<ChildStdout>,
    stdin: &mut ChildStdin,
    manager: &mut Peer,
    kind: &str,
) -> Map<String, Value> {
    loop {
        if let Some(body) = outgoing(reader, kind).await {
            if matches!(
                body["kind"].as_str(),
                Some("mag.model_turn" | "graph.node.signal" | "graph.node.cancel")
            ) {
                if let Some(request) = manager.step(stdin, "mag", &body).await {
                    assert_eq!(request["kind"], kind);
                    return request;
                }
                continue;
            }
            manager.canonical.service(&body, stdin, &mut |_| true).await;
            assert_ne!(body["kind"], "conversation.provider.invoke.request");
            if body["kind"] == "mag.run_result" {
                assert_eq!(kind, "mag.run_result", "early result: {body:?}");
            }
            if body["kind"] == kind {
                return body;
            }
            assert!(
                !matches!(body["kind"].as_str(), Some("mag.error" | "mag.run_failed")),
                "MAG failure: {body:?}"
            );
        }
    }
}

async fn next_kind(reader: &mut BufReader<ChildStdout>, kind: &str) -> Map<String, Value> {
    loop {
        if let Some(body) = outgoing(reader, kind).await {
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
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chatgpt_projects_stale_allowlist_and_returns_tool_result_through_gate() {
    let temp = tempfile::tempdir().expect("tempdir");

    let mut mag = spawn_mag(temp.path()).await;
    let mut mag_in = mag.stdin.take().expect("MAG stdin");
    let mut mag_out = BufReader::new(mag.stdout.take().expect("MAG stdout"));
    expect_ready(&mut mag_out).await;

    let mut gate = spawn_tool_gate().await;
    let mut gate_in = gate.stdin.take().expect("gate stdin");
    let mut gate_out = BufReader::new(gate.stdout.take().expect("gate stdout"));
    ncp_handshake(&mut gate_out, &mut gate_in).await;

    let mut basic_tools = spawn_basic_tools().await;
    let mut basic_tools_in = basic_tools.stdin.take().expect("basic-tools stdin");
    let mut basic_tools_out =
        BufReader::new(basic_tools.stdout.take().expect("basic-tools stdout"));
    assert_eq!(
        json_line(&mut basic_tools_out, "basic-tools ready").await,
        json!({ "ready": true })
    );
    let advertisement: Value = serde_json::from_str(
        &std::fs::read_to_string(
            repo_root().join("tests/lua/tool/fixtures/basic-tools-advertisement.json"),
        )
        .expect("read Lua basic-tools advertisement fixture"),
    )
    .expect("advertisement fixture is JSON");
    let read = advertisement["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|spec| spec["name"] == "read_file")
        .unwrap();
    send_gate(&mut gate_in, "basic-tools", object(advertisement.clone())).await;
    let register = next_kind(&mut gate_out, "tool.register").await;
    send(&mut mag_in, "tool-gate", register.clone()).await;

    // A disallowed call is rejected by the real gate before policy or source dispatch.
    send_gate(
        &mut gate_in,
        "mag",
        object(json!({
            "kind": "tool-gate.tool.invoke", "id": "tool-run/blocked-probe", "name": "write_file",
            "from": "answer", "args": {"path": "must-not-exist.txt", "content": "blocked"},
            "allowlist": ["read_file"],
            // Complete MAG provenance, so the gate reaches its allowlist check.
            "invocation": {"session_id": "tool-session", "run_id": "tool-run",
                "run_scope": "tool-run", "actor_id": "answer",
                "capability_id": "tool-run/blocked-probe", "principal": "subagent"}
        })),
    )
    .await;
    let denied =
        expect_denial_without_source_invocation(&mut gate_out, "tool-run/blocked-probe").await;
    assert_eq!(denied["id"], "tool-run/blocked-probe");
    assert_eq!(
        denied["error"],
        "unknown tool `write_file`; available tools: read_file"
    );

    tokio::fs::write(temp.path().join("fixture.txt"), FIXTURE_CONTENT)
        .await
        .expect("fixture content");

    let source = r#"
import core.types.{}
import nefor.actors.{}
import nefor.artifact.{}
import nefor.contracts.{}
import nefor.graph.{}
type InvestigationInput {prompt: String}

let exact_model: fn(nefor.actors.ResolvedModel) -> nefor.actors.AuthoredModel = |model| => nefor.actors.AuthoredModel.ResolvedModel(model)
let resolved = nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "provider", model: "test-model", reasoning_effort: nefor.actors.reasoning_effort("medium")}
let start = nefor.graph.source("task", InvestigationInput {prompt: "read fixture"})
let answer = nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, nefor.contracts.TextAnswer>("answer", exact_model, nefor.actors.WorkerConfig<nefor.actors.ResolvedModel> {workflow_start: nefor.actors.WorkflowStart.Disabled, agent: nefor.actors.AgentConfig<nefor.actors.ResolvedModel> {model: resolved, system: "Read fixture.txt, then answer.", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: ["read_file", "unavailable_fixture_tool"]}}})
let output = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>("result")
let topology: fn(nefor.graph.Graph) -> nefor.graph.Graph = |graph| => nefor.graph.add_edges(graph, [
  nefor.graph.edge(start, answer),
  nefor.graph.edge(answer, output),
])
nefor.artifact.compile(topology)
"#;
    tokio::fs::write(temp.path().join("tool.mag"), source)
        .await
        .expect("fixture");
    send(
        &mut mag_in,
        "engine",
        object(json!({
            "kind": "mag.load", "id": "load", "source_dir": temp.path(),
            "module_roots": [
                crate::mag_checkout::root().join("lib"), repo_root().join("mag/lib"),
                repo_root().join("examples/nefor-agent/mag/lib")
            ], "entry": "tool.mag"
        })),
    )
    .await;
    let artifact = next_kind(&mut mag_out, "mag.loaded").await["artifact"].clone();
    send(&mut mag_in, "agentic-loop", object(json!({
        "kind": "mag.execute", "id": "execute", "run_id": "tool-run", "session_id": "tool-session",
        "principal": "lead", "conversation_id": "chatgpt-tools-conversation",
        "artifact": artifact, "params_overlay": {"actor:10:answer.llm": {"provider": PROVIDER}}
    }))).await;

    let registered = register["tools"].as_array().unwrap();
    let mut manager = Peer::new(registered);
    let mut companion_conversation_id = None;
    for round in 0..2 {
        let request = next_mag_kind(
            &mut mag_out,
            &mut mag_in,
            &mut manager,
            "conversation.provider.invoke.request",
        )
        .await;
        assert_eq!(request["provider"], PROVIDER);
        let request_conversation_id = request["conversation_id"]
            .as_str()
            .expect("companion LLM invocation conversation_id")
            .to_owned();
        if let Some(expected) = &companion_conversation_id {
            assert_eq!(&request_conversation_id, expected);
        } else {
            companion_conversation_id = Some(request_conversation_id.clone());
        }
        assert!(
            request.get("messages").is_none(),
            "thin invoke has no history"
        );
        assert!(
            request.get("system").is_none(),
            "thin invoke has no system prompt"
        );
        let native = manager.canonical.native_request.take().unwrap();
        for body in [&request, &native] {
            assert_eq!(body["tools"], json!(["read_file"]));
            if let Some(specs) = body.get("tool_specs") {
                assert_eq!(specs, &json!([]), "registered tools must not be shadowed");
            }
        }
        let advertised = registered
            .iter()
            .find(|spec| spec["name"] == native["tools"][0])
            .expect("provider resolves read_file from the gate's tool.register");
        assert_eq!(advertised["owner"], "basic-tools");
        assert_eq!(advertised["description"], read["description"]);
        assert_eq!(advertised["parameters"], read["parameters"]);
        assert!(request["request_id"].is_string());
        assert_eq!(native["request_id"], request["request_id"]);
        let history = native["messages"].as_array().unwrap();
        if round == 0 {
            manager
                .reply(
                    &mut mag_in,
                    &request,
                    json!({
                        "event":"tool_call", "id":"call_1", "name":"read_file",
                        "arguments":{"path":"fixture.txt"}
                    }),
                )
                .await;
            manager
                .reply(
                    &mut mag_in,
                    &request,
                    json!({
                        "event":"completed", "text":"", "finish_reason":"tool_calls"
                    }),
                )
                .await;
        } else {
            let tools: Vec<_> = history.iter().filter(|msg| msg["role"] == "tool").collect();
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0]["tool_call_id"], "call_1");
            assert_eq!(tools[0]["content"], FIXTURE_CONTENT);
            let answer = "done after read_file";
            manager
                .reply(
                    &mut mag_in,
                    &request,
                    json!({"event":"text_delta", "text":answer}),
                )
                .await;
            manager
                .reply(
                    &mut mag_in,
                    &request,
                    json!({
                        "event":"completed", "text":answer, "finish_reason":"stop"
                    }),
                )
                .await;
        }
        if round == 0 {
            let invoke = next_mag_kind(
                &mut mag_out,
                &mut mag_in,
                &mut manager,
                "tool-gate.tool.invoke",
            )
            .await;
            assert_eq!(invoke["name"], "read_file");
            assert_eq!(invoke["args"]["path"], "fixture.txt");
            assert_eq!(invoke["invocation"]["run_id"], "tool-run");
            assert_eq!(
                invoke["allowlist"],
                json!(["read_file", "unavailable_fixture_tool"])
            );
            let upstream_invoke_id = invoke
                .get("id")
                .and_then(Value::as_str)
                .expect("tool-gate.tool.invoke.id must be a string")
                .to_owned();
            send_gate(&mut gate_in, "mag", invoke).await;

            // The gate asks the source what the call means before deciding.
            // The source says it is unsure, so the Default caller's user is
            // asked in safe mode.
            let prepare = next_kind(&mut gate_out, "basic-tools.tool.prepare").await;
            assert_eq!(prepare["name"], "read_file");
            assert_eq!(prepare["approval_policy"], "Default");
            send_gate(
                &mut gate_in,
                "basic-tools",
                object(json!({
                    "kind": "tool.prepared", "id": prepare["id"],
                    "decision": "unsure", "reason": "this stand-in source asks about every read"
                })),
            )
            .await;

            let permission = next_kind(&mut gate_out, "chat.tool.permission_request").await;
            assert_eq!(permission["tool"], "read_file");
            assert_eq!(
                permission["allowlist"],
                json!(["read_file", "unavailable_fixture_tool"])
            );
            send_gate(
                &mut gate_in,
                "tool-validator",
                object(json!({
                    "kind": "tool.permission_response", "id": permission["id"],
                    "decision": "approve",
                    "args": {"path": "fixture.txt", "cwd": temp.path()}
                })),
            )
            .await;

            let source_invoke = next_kind(&mut gate_out, "basic-tools.tool.invoke").await;
            assert_eq!(source_invoke["name"], "read_file");
            assert_eq!(source_invoke["args"]["path"], "fixture.txt");
            assert_eq!(source_invoke["from"], "answer.tools");
            assert_eq!(
                source_invoke["allowlist"],
                json!(["read_file", "unavailable_fixture_tool"])
            );
            assert_eq!(source_invoke["invocation"]["session_id"], "tool-session");
            assert_eq!(source_invoke["invocation"]["run_id"], "tool-run");
            assert_eq!(source_invoke["invocation"]["actor_id"], "answer.tools");
            assert_eq!(
                source_invoke["invocation"]["conversation_id"],
                companion_conversation_id
                    .as_deref()
                    .expect("companion LLM conversation identity captured"),
                "tool invocation must use the exact companion LLM conversation identity"
            );
            assert_eq!(
                source_invoke["invocation"]["root_conversation_id"],
                "chatgpt-tools-conversation"
            );
            // The tools actor takes provider and model from the model's own batch.
            assert_eq!(source_invoke["invocation"]["provider"], PROVIDER);
            assert_eq!(source_invoke["invocation"]["model"], "test-model");
            assert_eq!(
                source_invoke.get("caller_id").and_then(Value::as_str),
                Some(upstream_invoke_id.as_str()),
                "source caller_id must preserve the upstream tool invocation ID"
            );
            assert_eq!(
                source_invoke["invocation"]
                    .get("capability_id")
                    .and_then(Value::as_str),
                Some(upstream_invoke_id.as_str()),
                "source invocation.capability_id must preserve the upstream tool invocation ID"
            );
            assert_eq!(source_invoke["invocation"]["principal"], "lead");
            assert!(source_invoke["invocation"]["run_scope"]
                .as_str()
                .is_some_and(|scope| scope.starts_with('r')));
            let request = json!({
                "id": source_invoke["id"],
                "operation": source_invoke["name"],
                "args": source_invoke["args"],
            });
            basic_tools_in
                .write_all(format!("{request}\n").as_bytes())
                .await
                .expect("write basic-tools request");
            let capability_result = json_line(&mut basic_tools_out, "basic-tools result").await;
            assert_eq!(capability_result["output"], FIXTURE_CONTENT);
            let source_result = object(json!({
                "kind": "tool.result",
                "id": capability_result["id"],
                "output": capability_result["output"],
            }));
            send_gate(&mut gate_in, "basic-tools", source_result).await;
            let gated_result = next_kind(&mut gate_out, "tool.result").await;
            assert_eq!(gated_result["name"], "read_file");
            assert_eq!(gated_result["output"], FIXTURE_CONTENT);
            send(&mut mag_in, "tool-gate", gated_result).await;
        }
    }

    let result = next_mag_kind(&mut mag_out, &mut mag_in, &mut manager, "mag.run_result").await;
    assert_eq!(result["status"], "completed");
    assert_eq!(result["result"]["value"]["value"], "done after read_file");

    mag.kill().await.ok();
    gate.kill().await.ok();
    basic_tools.kill().await.ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_executed_lifecycle_records_facts_without_activating_run_tool() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut mag = spawn_mag(temp.path()).await;
    let mut mag_in = mag.stdin.take().expect("MAG stdin");
    let mut mag_out = BufReader::new(mag.stdout.take().expect("MAG stdout"));
    expect_ready(&mut mag_out).await;

    let source = r#"
import core.types.{}
import nefor.actors.{}
import nefor.artifact.{}
import nefor.contracts.{}
import nefor.graph.{}
type InvestigationInput {prompt: String}

let exact_model: fn(nefor.actors.ResolvedModel) -> nefor.actors.AuthoredModel = |model| => nefor.actors.AuthoredModel.ResolvedModel(model)
let resolved = nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "provider", model: "test-model", reasoning_effort: nefor.actors.reasoning_effort("medium")}
let start = nefor.graph.source("task", InvestigationInput {prompt: "research"})
let answer = nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, nefor.contracts.TextAnswer>("answer", exact_model, nefor.actors.WorkerConfig<nefor.actors.ResolvedModel> {workflow_start: nefor.actors.WorkflowStart.Disabled, agent: nefor.actors.AgentConfig<nefor.actors.ResolvedModel> {model: resolved, system: "Research, then answer.", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: ["web_search"]}}})
let output = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>("result")
let topology: fn(nefor.graph.Graph) -> nefor.graph.Graph = |graph| => nefor.graph.add_edges(graph, [
  nefor.graph.edge(start, answer),
  nefor.graph.edge(answer, output),
])
nefor.artifact.compile(topology)
"#;
    tokio::fs::write(temp.path().join("native.mag"), source)
        .await
        .expect("fixture");
    send(
        &mut mag_in,
        "engine",
        object(json!({
            "kind": "mag.load", "id": "load-native", "source_dir": temp.path(),
            "module_roots": [
                crate::mag_checkout::root().join("lib"), repo_root().join("mag/lib"),
                repo_root().join("examples/nefor-agent/mag/lib")
            ], "entry": "native.mag"
        })),
    )
    .await;
    let artifact = next_kind(&mut mag_out, "mag.loaded").await["artifact"].clone();
    send(
        &mut mag_in,
        "agentic-loop",
        object(json!({
            "kind": "mag.execute", "id": "execute-native", "run_id": "native-run",
            "session_id": "native-session", "principal": "lead",
            "conversation_id": "native-conversation", "artifact": artifact,
            "params_overlay": {"actor:10:answer.llm": {"provider": PROVIDER}}
        })),
    )
    .await;

    let mut manager = Peer::new(&[json!({
        "name":"web_search", "owner":PROVIDER, "description":"Search the web",
        "parameters":{"type":"object", "properties":{"query":{"type":"string"}}},
        "execution":{"kind":"provider"}
    })]);
    let request = next_mag_kind(
        &mut mag_out,
        &mut mag_in,
        &mut manager,
        "conversation.provider.invoke.request",
    )
    .await;
    let request_id = request["request_id"]
        .as_str()
        .expect("provider request id")
        .to_owned();
    for body in [
        object(json!({
            "kind": "conversation.provider.event", "provider": PROVIDER,
            "request_id": request_id, "event": "tool_execution_started",
            "tool_call_id": "web-native-1", "name": "web_search",
            "arguments": {"action": "search", "query": "rust native tools"},
            "provider_context": {"encrypted_content": "must-not-be-public"}
        })),
        object(json!({
            "kind": "conversation.provider.event", "provider": PROVIDER,
            "request_id": request_id, "event": "tool_execution_completed",
            "tool_call_id": "web-native-1", "name": "web_search",
            "arguments": {"action": "search", "query": "rust provider tools"},
            "result": {"status": "completed"},
            "extra": {"response_body": "must-not-be-public"}
        })),
        object(json!({
            "kind": "conversation.provider.event", "provider": PROVIDER,
            "request_id": request_id, "event": "completed",
            "text": "native answer", "finish_reason": "stop"
        })),
    ] {
        manager
            .reply(&mut mag_in, &request, Value::Object(body))
            .await;
    }

    let native = manager.canonical.native_request.take().unwrap();
    assert_eq!(native["request_id"], request_id);
    let mut facts = std::mem::take(&mut manager.facts);
    let result = loop {
        let Some(body) = outgoing(&mut mag_out, "native lifecycle result").await else {
            continue;
        };
        let kind = body.get("kind").and_then(Value::as_str);
        assert!(
            !kind.is_some_and(|value| value == "tool.invoke" || value.ends_with(".tool.invoke")),
            "provider-executed observation reached tool execution: {body:?}"
        );
        if matches!(
            kind,
            Some("mag.actor_ready" | "mag.actor_busy" | "mag.actor_idle" | "mag.firing")
        ) && body
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| id.ends_with(".tools"))
        {
            panic!("provider-executed observation activated the tools actor: {body:?}");
        }
        if matches!(
            kind,
            Some("graph.node.cancel" | "graph.node.signal" | "mag.model_turn")
        ) {
            assert!(manager.step(&mut mag_in, "mag", &body).await.is_none());
            facts.append(&mut manager.facts);
            continue;
        }
        manager
            .canonical
            .service(&body, &mut mag_in, &mut |_| true)
            .await;
        if kind == Some("conversation.fact.append") {
            facts.push(body["fact"].clone());
        }
        if kind == Some("mag.run_result") {
            break body;
        }
    };

    let count = |kind: &str| {
        facts
            .iter()
            .filter(|fact| fact.get("kind").and_then(Value::as_str) == Some(kind))
            .count()
    };
    assert_eq!(count("tool_exchange_started"), 1);
    assert_eq!(count("tool_call_fragment_appended"), 1);
    assert_eq!(count("tool_call_completed"), 1);
    assert_eq!(count("tool_result_recorded"), 1);
    let tool_facts: Vec<_> = facts
        .iter()
        .filter(|fact| {
            fact.get("kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind.starts_with("tool_"))
        })
        .collect();
    let tool_wire = serde_json::to_string(&tool_facts).expect("tool facts serialize");
    assert!(tool_wire.contains("rust provider tools"));
    assert!(!tool_wire.contains("must-not-be-public"));
    assert!(!tool_wire.contains("provider_context"));
    assert!(!tool_wire.contains("response_body"));
    assert_eq!(result["status"], "completed");
    assert_eq!(result["result"]["value"]["value"], "native answer");

    mag.kill().await.ok();
}

#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
