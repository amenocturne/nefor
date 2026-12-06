//! MVP acceptance test for the mag actor-kernel runtime — deterministic and
//! rerunnable against the real plugin process.
//!
//! The fixture speaks both canonical capability protocols. Provider turns are
//! thin `conversation.provider.invoke.request` messages answered by correlated
//! manager-relayed `conversation.provider.event` observations. Tool calls
//! are rewritten onto `<gate>.tool.invoke` and answered with `tool.result`.
//! Every response is driven by observed request content and correlated only by
//! the request's opaque `request_id`; no provider-owned conversation state is
//! reconstructed or parsed.
//!
//! The graph: TWO agents (`a1.*`, `a2.*`) composed in one modification, each a
//! full provider loop (`llm → run-tool → tool-result → llm`),
//! with `a1.llm` declared as the structural result boundary. Each agent is seeded with a
//! `generic-provider.ProviderOut`, so both fire their `llm` turn straight off
//! the initial messages with no `adapter` factory needed (the shipped kernel registers
//! no `adapter`; the entry adapter of the design fixture is elided by seeding
//! the `llm` input directly).
//!
//! The six acceptance steps, each asserted below (see `SIX STEPS` markers):
//!   1. Two stdlib agents in one graph.
//!   2. Load → initial modification → constellation registers, actors
//!      construct + ready at their first firing.
//!   3. Both agents run their provider loops against the deterministic
//!      provider; every surviving-agent node output persists to its per-node
//!      file, typed per the declared contracts.
//!   4. One agent (`a2`) is killed mid-flight: its in-flight provider request
//!      aborts (the `<provider>.completion.cancel` envelope observably reaches
//!      the wire), its late terminal event is voided (no output file), and the
//!      other agent is unaffected.
//!   5. The structural result boundary receives the surviving agent's typed
//!      result (asserted inline and on the persisted actor output).
//!   6. The kernel speaks only its own wire vocabulary: no legacy `dag.*` /
//!      `graph.*` event appears on the wire.
//!
//! PLACEMENT (flagged). This runs at plugin level (spawn `mag-plugin`, drive
//! its stdio), the pattern of `execute.rs` — NOT engine-spawn (the
//! `agentic_cli_mock_e2e` engine-spawn tests are the repo's known flaky spot).
//! Step 6 guards against the kernel ever (re)growing the deleted
//! reasoner-graph kinds. The whole run is event-driven and settles in well
//! under a second.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use nefor_protocol::{Body, Envelope, PluginName, PluginOutgoing, SystemBody, Timestamp};
use serde_json::{json, Map, Value};
use tokio::io::DuplexStream as ChildStdin;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Child;

#[path = "support/canonical_conversation.rs"]
mod canonical_conversation;
#[path = "support/canonical_conversation_service.rs"]
mod canonical_conversation_service;
#[path = "support/regression_conversation_process.rs"]
mod regression_conversation_process;
use regression_conversation_process::ProcessStream as ProcessReader;
use tokio::time::timeout;

fn binary_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mag-plugin"))
}

fn kernel_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lua/mag-kernel/init.lua")
}

/// The provider capability name targeted by the `llm` actors.
const PROVIDER: &str = "chatgpt-provider";
/// The gate bus name threaded via `--tool-gate`, mirroring the example agent
/// composition (examples/nefor-agent/init.lua). Tool invocations must reach the wire as
/// `<GATE>.tool.invoke`, never a bare `tool.invoke`.
const GATE: &str = "tool-gate";
const SESSION_ID: &str = "acceptance-session";
const RUN_NAME: &str = "acceptance-run";

async fn spawn_mag(data_dir: &std::path::Path, sessions_root: Option<&std::path::Path>) -> Child {
    let mut cmd = tokio::process::Command::new(binary_path());
    cmd.arg("--kernel")
        .arg(kernel_path())
        .arg("--tool-gate")
        .arg(GATE)
        .env("NEFOR_DATA_DIR", data_dir)
        .env("NEFOR_SESSIONS_DIR", data_dir.join("inherited sessions"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(root) = sessions_root {
        cmd.arg("--sessions-root").arg(root);
    }
    cmd.spawn().expect("spawn mag-plugin")
}

const READ_TIMEOUT: Duration = Duration::from_secs(30);

async fn read_outgoing(reader: &mut ProcessReader, expecting: &str) -> PluginOutgoing {
    let mut line = String::new();
    match timeout(READ_TIMEOUT, reader.read_line(&mut line)).await {
        Ok(Ok(0)) => panic!("mag stdout closed while expecting {expecting}"),
        Ok(Ok(_)) => PluginOutgoing::parse_line(line.trim_end()).expect("parse outgoing"),
        Ok(Err(e)) => panic!("read mag stdout while expecting {expecting}: {e}"),
        Err(_) => panic!("timed out waiting for mag output while expecting {expecting}"),
    }
}

async fn write_env(stdin: &mut ChildStdin, env: Envelope) {
    stdin
        .write_all(env.to_line().as_bytes())
        .await
        .expect("write envelope");
    stdin.write_all(b"\n").await.expect("write newline");
    stdin.flush().await.expect("flush envelope");
}

async fn send_event(stdin: &mut ChildStdin, body: Map<String, Value>) {
    let kind = body.get("kind").and_then(Value::as_str);
    let source = if kind == Some("mag.execute") {
        PluginName::new("custom-runner").expect("custom runner plugin name")
    } else if kind == Some("action.result") {
        PluginName::new("actions").expect("actions plugin name")
    } else if kind == Some("conversation.provider.event") {
        PluginName::new("conversation-manager").expect("manager plugin name")
    } else {
        PluginName::engine()
    };
    write_env(stdin, Envelope::event(source, Timestamp::now(), body)).await;
}

fn event_body(out: &PluginOutgoing) -> Option<&Map<String, Value>> {
    match &out.body {
        Body::Event(map) => Some(map),
        _ => None,
    }
}

fn body_kind(body: &Map<String, Value>) -> Option<&str> {
    body.get("kind").and_then(Value::as_str)
}

/// Build the two-agent modification. Each agent `aN` is a full provider loop:
/// `aN.llm → aN.run-tool → aN.tool-result → aN.llm`. `a1.llm` is the declared
/// result on `nefor.agent.Result`. Both `llm`s are seeded with a
/// `generic-provider.ProviderOut` so they fire off the initial messages.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultShape {
    Direct,
    Unwrap,
    Tuple,
    List,
}

fn two_agent_program(shape: ResultShape) -> Value {
    fn primitive(name: &str) -> Value {
        json!({"kind":"primitive","name":name})
    }
    fn record(name: &str, fields: Vec<(&str, Value)>) -> Value {
        json!({
            "kind":"named", "name":name, "arguments":[],
            "body":{"kind":"record","fields":fields.into_iter().map(|(name, r#type)| json!({"name":name,"type":r#type})).collect::<Vec<_>>()}
        })
    }
    fn named(name: &str) -> Value {
        match name {
            "nefor.contracts.ProviderInput" => {
                record(name, vec![("content", primitive("JsonValue"))])
            }
            "nefor.wire.ToolCall" => record(
                name,
                vec![
                    ("args", primitive("JsonValue")),
                    ("id", primitive("String")),
                    ("name", primitive("String")),
                ],
            ),
            "nefor.wire.ToolCalls" => record(
                name,
                vec![
                    (
                        "calls",
                        json!({"kind":"list","item":named("nefor.wire.ToolCall")}),
                    ),
                    (
                        "request_local_tools",
                        json!({"kind":"list","item":primitive("String")}),
                    ),
                ],
            ),
            "nefor.wire.ToolHandle" => record(name, vec![("results", primitive("JsonValue"))]),
            "nefor.contracts.TextAnswer" => {
                json!({"kind":"named","name":name,"arguments":[],"body":primitive("String")})
            }
            "nefor.contracts.OptionalIdentifier" => record(
                name,
                vec![
                    ("present", primitive("Bool")),
                    ("value", primitive("String")),
                ],
            ),
            "nefor.contracts.ProviderError" => record(
                name,
                vec![
                    ("detail", named("nefor.contracts.OptionalIdentifier")),
                    ("message", primitive("String")),
                ],
            ),
            "nefor.contracts.OutputViolation" => record(
                name,
                vec![
                    ("actual", primitive("String")),
                    ("code", primitive("String")),
                    ("expected", primitive("String")),
                    ("message", primitive("String")),
                    ("path", primitive("String")),
                ],
            ),
            "nefor.contracts.OutputValidationError" => record(
                name,
                vec![(
                    "violations",
                    json!({"kind":"list","item":named("nefor.contracts.OutputViolation")}),
                )],
            ),
            "nefor.contracts.AgentErrorReason" => json!({
                "kind":"adt", "name":name, "arguments":[], "constructors":[
                    {"name":"OutputValidationError","payload":named("nefor.contracts.OutputValidationError")},
                    {"name":"ProviderError","payload":named("nefor.contracts.ProviderError")}
                ]
            }),
            "nefor.contracts.AgentError" => record(
                name,
                vec![
                    ("last_output", primitive("JsonValue")),
                    ("reason", named("nefor.contracts.AgentErrorReason")),
                ],
            ),
            other => json!({"kind":"named","name":other,"arguments":[]}),
        }
    }
    fn endpoint(id: &str) -> Value {
        json!({"constructor":"ActorEndpoint","value":{"id":id}})
    }
    fn type_id(semantic_type: &Value) -> String {
        mag::json::concrete_type_from_json(semantic_type)
            .expect("fixture semantic type")
            .stable_id()
            .as_str()
            .to_owned()
    }
    fn port(id: &str, wire: &str, semantic_type: &Value) -> Value {
        json!({
            "endpoint": endpoint(id),
            "type": semantic_type,
            "type_id": type_id(semantic_type),
            "wire": wire
        })
    }
    fn boundary(id: &str, wire: &str, semantic_type: &Value) -> Value {
        json!({
            "type": semantic_type,
            "type_id": type_id(semantic_type),
            "leaves": [{"port": port(id, wire, semantic_type), "steps": []}],
            "through": []
        })
    }
    fn agent(prefix: &str) -> (Vec<Value>, Vec<Value>) {
        let provider_input = named("nefor.contracts.ProviderInput");
        let tool_calls = named("nefor.wire.ToolCalls");
        let text_answer = named("nefor.contracts.TextAnswer");
        let agent_error = named("nefor.contracts.AgentError");
        let result = json!({
            "kind":"adt", "name":"core.types.Result",
            "arguments":[agent_error.clone(), text_answer.clone()],
            "constructors":[
                {"name":"Error","payload":agent_error},
                {"name":"Ok","payload":text_answer}
            ]
        });
        let tool_handle = named("nefor.wire.ToolHandle");
        let llm = format!("{prefix}.llm");
        let run_tool = format!("{prefix}.run-tool");
        let tool_result = format!("{prefix}.tool-result");
        let actors = vec![
            json!({
                "id": llm,
                "factory": "llm",
                "type_arguments": [result.clone()],
                "input": port(&llm, "generic-provider.ProviderOut", &provider_input),
                "outputs":[port(&llm, "generic-tool.ToolCalls", &tool_calls), port(&llm, "nefor.agent.Result", &result)],
                "params": {"$mag": "packed-value", "value": {
                    "model": "opus", "provider": PROVIDER, "system": "work",
                    "compaction_policy": {"constructor": "Disabled"},
                    "tool_approval_policy": {"constructor": "Default"},
                    "output_type": "text-answer", "error_type": "agent-error",
                    "provider_error_type": "provider-error"
                }}
            }),
            json!({
                "id": run_tool,
                "factory": "run-tool",
                "type_arguments": [],
                "input": port(&run_tool, "generic-tool.ToolCalls", &tool_calls),
                "outputs":[port(&run_tool, "generic-tool.ToolHandle", &tool_handle)],
                "params": {"$mag": "packed-value", "value": {
                    "model":"opus", "provider":PROVIDER, "model_profile":{"present":false,"value":""},
                    "conversation_peer":llm, "tools":[], "tool_approval_policy":{"constructor":"Default"}
                }}
            }),
            json!({
                "id": tool_result,
                "factory": "tool-result",
                "type_arguments": [],
                "input": port(&tool_result, "generic-tool.ToolHandle", &tool_handle),
                "outputs":[port(&tool_result, "generic-provider.ProviderOut", &provider_input)],
                "params": {"$mag": "packed-value", "value": {}}
            }),
        ];
        let routes = vec![
            json!({"id":format!("{prefix}.llm-to-run-tool"),"from":port(&llm,"generic-tool.ToolCalls",&tool_calls),"to":port(&run_tool,"generic-tool.ToolCalls",&tool_calls),"transforms":[]}),
            json!({"id":format!("{prefix}.run-tool-to-tool-result"),"from":port(&run_tool,"generic-tool.ToolHandle",&tool_handle),"to":port(&tool_result,"generic-tool.ToolHandle",&tool_handle),"transforms":[]}),
            json!({"id":format!("{prefix}.tool-result-to-llm"),"from":port(&tool_result,"generic-provider.ProviderOut",&provider_input),"to":port(&llm,"generic-provider.ProviderOut",&provider_input),"transforms":[]}),
        ];
        (actors, routes)
    }

    let (mut actors, mut routes) = agent("a1");
    let (a2_actors, a2_routes) = agent("a2");
    actors.extend(a2_actors);
    routes.extend(a2_routes);
    let provider_input = named("nefor.contracts.ProviderInput");
    let result = json!({
        "kind":"adt", "name":"core.types.Result", "arguments":[named("nefor.contracts.AgentError"), named("nefor.contracts.TextAnswer")],
        "constructors":[{"name":"Error","payload":named("nefor.contracts.AgentError")},{"name":"Ok","payload":named("nefor.contracts.TextAnswer")}]
    });
    let mut types = Map::new();
    for actor in &actors {
        let ports = std::iter::once(&actor["input"]).chain(
            actor["outputs"]
                .as_array()
                .expect("fixture actor outputs")
                .iter(),
        );
        for port in ports {
            types.insert(
                port["type_id"]
                    .as_str()
                    .expect("fixture port type id")
                    .to_owned(),
                port["type"].clone(),
            );
        }
    }
    let mut result_boundary = boundary("a1.llm", "nefor.agent.Result", &result);
    if shape != ResultShape::Direct {
        let answer = named("nefor.contracts.TextAnswer");
        result_boundary["type"] = answer.clone();
        result_boundary["type_id"] = json!(type_id(&answer));
        result_boundary["leaves"][0]["steps"] = json!([{
            "constructor": "Unpack",
            "value": {"owner": result, "constructor": "Ok", "payload": answer}
        }]);
    }
    if matches!(shape, ResultShape::Tuple | ResultShape::List) {
        let answer = named("nefor.contracts.TextAnswer");
        let (kind, combined) = if shape == ResultShape::Tuple {
            (
                "product",
                json!({"kind":"product", "items":[answer, answer]}),
            )
        } else {
            ("list", json!({"kind":"list", "item":answer}))
        };
        let mut leaves = vec![result_boundary["leaves"][0].clone(); 2];
        for (slot, leaf) in leaves.iter_mut().enumerate() {
            leaf["steps"].as_array_mut().unwrap().push(json!({
                "constructor": "Assemble",
                "value": {"inputs":[answer, answer], "output":combined,
                    "slot":slot, "path":[0], "kind":kind}
            }));
        }
        result_boundary["type_id"] = json!(type_id(&combined));
        result_boundary["type"] = combined;
        result_boundary["leaves"] = json!(leaves);
    }
    json!({
        "format": "nefor.mag",
        "version": 4,
        "kind": "program",
        "program": {
            "initial": {
                "types": types,
                "actors": actors,
                "routes": routes,
                "messages": [
                    { "to": port("a1.llm", "generic-provider.ProviderOut", &provider_input), "transforms": [], "semantic_type":provider_input, "semantic_type_id":type_id(&named("nefor.contracts.ProviderInput")), "content": { "$mag": "packed-value", "value": { "kind": "generic-provider.ProviderOut", "messages": [{ "role": "user", "content": "go-a1" }], "semantic_value":{"content":{"messages":[{"role":"user","content":"go-a1"}]}} } } },
                    { "to": port("a2.llm", "generic-provider.ProviderOut", &named("nefor.contracts.ProviderInput")), "transforms": [], "semantic_type":named("nefor.contracts.ProviderInput"), "semantic_type_id":type_id(&named("nefor.contracts.ProviderInput")), "content": { "$mag": "packed-value", "value": { "kind": "generic-provider.ProviderOut", "messages": [{ "role": "user", "content": "go-a2" }], "semantic_value":{"content":{"messages":[{"role":"user","content":"go-a2"}]}} } } }
                ],
                "nodes": [
                    {"path":["a1.llm"],"members":["a1.llm"]},
                    {"path":["a1.run-tool"],"members":["a1.run-tool"]},
                    {"path":["a1.tool-result"],"members":["a1.tool-result"]},
                    {"path":["a2.llm"],"members":["a2.llm"]},
                    {"path":["a2.run-tool"],"members":["a2.run-tool"]},
                    {"path":["a2.tool-result"],"members":["a2.tool-result"]}
                ],
                "kills": [],
                "result": {"from": result_boundary}
            },
            "operations": []
        }
    })
}

/// A `tool.result` reply carrying `output` — the gate's reply shape
/// (plugins/tool-gate: broadcast `tool.result { id, output | error }` keyed by
/// the caller's id), which the plugin reads via main.rs handle_tool_result.
/// Answers each `<GATE>.tool.invoke` the bridge put on the wire.
fn tool_result(id: &str, output: Value) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("kind".into(), Value::String("tool.result".into()));
    m.insert("id".into(), Value::String(id.to_owned()));
    m.insert("output".into(), output);
    m
}

fn completion_event(
    request_id: &str,
    event: &str,
    fields: Map<String, Value>,
) -> Map<String, Value> {
    let mut body = fields;
    body.insert(
        "kind".into(),
        Value::String("conversation.provider.event".into()),
    );
    body.insert("provider".into(), Value::String(PROVIDER.into()));
    body.insert("request_id".into(), Value::String(request_id.to_owned()));
    body.insert("event".into(), Value::String(event.to_owned()));
    body
}

fn completed(request_id: &str, fields: Value) -> Map<String, Value> {
    completion_event(
        request_id,
        "completed",
        fields
            .as_object()
            .expect("completion fields are an object")
            .clone(),
    )
}

#[tokio::test]
async fn interrupted_authored_stream_keeps_terminal_suffix() {
    check_interrupted_authored_stream(Some("Partial answer"), "Partial answer — terminal suffix\n")
        .await;
}

#[tokio::test]
async fn interrupted_authored_stream_keeps_terminal_only_text() {
    check_interrupted_authored_stream(None, "  Terminal-only answer\n").await;
}

async fn check_interrupted_authored_stream(delta: Option<&str>, text: &str) {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let scratch = tempfile::tempdir_in(&manifest).expect("test data dir");
    std::fs::write(scratch.path().join("mag.toml"), "version = 1\n").unwrap();
    std::fs::write(
        scratch.path().join("main.mag"),
        include_str!("fixtures/interrupted-stream.mag"),
    )
    .unwrap();
    let mut child = spawn_mag(scratch.path(), Some(&scratch.path().join("sessions"))).await;
    let (mut stdin, mut reader) =
        regression_conversation_process::attach(&mut child, PROVIDER, None);
    let ready = read_outgoing(&mut reader, "system ready").await;
    assert!(matches!(ready.body, Body::System(SystemBody::Ready { .. })));
    write_env(
        &mut stdin,
        Envelope::system(
            PluginName::engine(),
            Timestamp::now(),
            SystemBody::ReadyOk {
                engine_version: "test".into(),
            },
        ),
    )
    .await;
    let object = |value: Value| value.as_object().expect("event object").clone();
    send_event(&mut stdin, object(json!({
        "kind": "mag.build", "id": "build-interrupted", "project_root": scratch.path(),
        "cache_dir": scratch.path().join("cache"), "entry": "main.mag",
        "module_roots": [manifest.join("../../mag/lib"), manifest.join("../../examples/nefor-agent/mag/lib")],
    }))).await;
    let artifact = loop {
        let event = read_outgoing(&mut reader, "mag.loaded").await;
        let body = event_body(&event).expect("build event");
        if body_kind(body) != Some("mag.hello") {
            assert_eq!(body_kind(body), Some("mag.loaded"), "{body:?}");
            break body["artifact"].clone();
        }
    };
    send_event(
        &mut stdin,
        object(json!({
            "kind": "mag.execute", "id": "exec-interrupted", "run_id": RUN_NAME,
            "session_id": SESSION_ID, "artifact": artifact,
        })),
    )
    .await;

    let mut facts = Vec::new();
    let mut request_id = None;
    let result = loop {
        let event = read_outgoing(&mut reader, "interrupted turn result").await;
        let body = event_body(&event).expect("runtime event");
        assert_ne!(
            body.get("wire").and_then(Value::as_str),
            Some("nefor.turn.Completed")
        );
        match body_kind(body) {
            Some("mag.error") => panic!("interrupted graph rejected: {body:?}"),
            Some("conversation.provider.invoke.request") => {
                let id = body["request_id"].as_str().unwrap();
                assert!(
                    request_id.replace(id.to_owned()).is_none(),
                    "provider refired: {body:?}"
                );
                if let Some(delta) = delta {
                    send_event(
                        &mut stdin,
                        completion_event(id, "text_delta", object(json!({"text": delta}))),
                    )
                    .await;
                }
                // The runtime observes the whole event, then the bridge replies with only the error.
                send_event(
                    &mut stdin,
                    completion_event(
                        id,
                        "interrupted",
                        object(json!({
                            "message": "mock interrupt", "text": text,
                        })),
                    ),
                )
                .await;
            }
            Some("conversation.fact.append") => facts.push(body["fact"].clone()),
            Some("mag.run_result") => break body.clone(),
            _ => {}
        }
    };
    assert!(request_id.is_some());
    assert_eq!(result["status"], "completed", "{result:?}");
    assert_eq!(result["result"]["value"]["constructor"], "Error");
    let reason = &result["result"]["value"]["value"]["reason"];
    assert_eq!(reason["constructor"], "ProviderError");
    assert_eq!(reason["value"]["message"], "mock interrupt");
    assert!(result["result"].get("dynamic").is_none());
    let kinds = |kind: &'static str| facts.iter().filter(move |fact| fact["kind"] == kind);
    assert_eq!(kinds("turn_started").count(), 1, "{facts:?}");
    assert_eq!(kinds("turn_interrupted").count(), 1, "{facts:?}");
    assert_eq!(kinds("turn_completed").count(), 0, "{facts:?}");
    assert_eq!(kinds("turn_failed").count(), 0, "{facts:?}");
    let assistants: Vec<_> = kinds("message_started")
        .filter(|fact| fact["role"] == "assistant")
        .collect();
    assert_eq!(assistants.len(), 1, "{facts:?}");
    let assistant = &assistants[0]["message_id"];
    assert_eq!(
        kinds("message_completed")
            .filter(|f| f["message_id"] == *assistant)
            .count(),
        1
    );
    let chunks: Vec<_> = kinds("content_chunk_appended")
        .filter(|f| f["message_id"] == *assistant && f["chunk"]["kind"] == "text")
        .map(|f| f["chunk"]["data"].as_str().unwrap())
        .collect();
    let expected = match delta {
        Some(delta) => vec![delta, text.strip_prefix(delta).unwrap()],
        None => vec![text],
    };
    assert_eq!(chunks, expected);
}

#[tokio::test]
async fn two_agents_one_killed_mid_flight_the_other_completes() {
    assert_persisted_survivor(true, ResultShape::Direct).await;
}

#[tokio::test]
async fn standalone_mag_persists_to_the_environment_selected_root() {
    assert_persisted_survivor(false, ResultShape::Direct).await;
}

#[tokio::test]
async fn transformed_terminal_keeps_node_bytes_and_hands_off_the_projection() {
    assert_persisted_survivor(true, ResultShape::Unwrap).await;
}

#[tokio::test]
async fn tuple_terminal_has_its_own_output_arrival() {
    assert_persisted_survivor(true, ResultShape::Tuple).await;
}

#[tokio::test]
async fn list_terminal_has_its_own_output_arrival() {
    assert_persisted_survivor(true, ResultShape::List).await;
}

#[tokio::test]
async fn actor_free_result_has_an_output_arrival() {
    let scratch = tempfile::tempdir().expect("temp data dir");
    let sessions_root = scratch.path().join("sessions");
    let mut child = spawn_mag(scratch.path(), Some(&sessions_root)).await;
    let (mut stdin, mut reader) =
        regression_conversation_process::attach(&mut child, "chatgpt-provider", None);
    let ready = read_outgoing(&mut reader, "system ready").await;
    assert!(matches!(ready.body, Body::System(SystemBody::Ready { .. })));
    write_env(
        &mut stdin,
        Envelope::system(
            PluginName::engine(),
            Timestamp::now(),
            SystemBody::ReadyOk {
                engine_version: "test".into(),
            },
        ),
    )
    .await;
    let item = json!({"kind":"primitive", "name":"String"});
    let list = json!({"kind":"list", "item":item});
    let type_id = mag::json::concrete_type_from_json(&list)
        .unwrap()
        .stable_id();
    send_event(
        &mut stdin,
        json!({
            "kind":"mag.execute", "id":"exec-empty", "run_id":RUN_NAME, "session_id":SESSION_ID,
            "artifact":{"format":"nefor.mag", "version":4, "kind":"program", "program":{
                "initial":{"types":{}, "actors":[], "messages":[], "routes":[], "nodes":[], "kills":[],
                    "result":{"from":{"type":list, "type_id":type_id.as_str(), "leaves":[],
                        "through":[{"steps":[{"constructor":"EmptyList", "value":item}]}]}}},
                "operations":[]}}
        })
        .as_object()
        .unwrap()
        .clone(),
    )
    .await;
    let mut arrival = None;
    loop {
        let event = read_outgoing(&mut reader, "actor-free completion").await;
        let Some(body) = event_body(&event) else {
            continue;
        };
        match body_kind(body) {
            Some("mag.error") => panic!("actor-free graph rejected: {body:?}"),
            Some("mag.arrival") => {
                assert_eq!(body["from"], "mag.result");
                assert!(arrival.replace(body["arrival_id"].clone()).is_none());
            }
            Some("mag.run_result") => {
                let arrival = arrival.expect("output arrival precedes the run result");
                let ordinal = arrival.as_str().unwrap().strip_prefix("arrival:").unwrap();
                let dir = sessions_root
                    .join(SESSION_ID)
                    .join("mag/runs")
                    .join(RUN_NAME);
                let path = dir.join(format!("@arrival-{ordinal}.output"));
                assert_eq!(body["status"], "completed");
                assert_eq!(body["output_path"], path.to_str().unwrap());
                assert_eq!(body["result"]["arrival_id"], arrival);
                assert_eq!(body["result"]["kind"], "mag.Unit");
                assert_eq!(body["result"]["value"], json!([]));
                assert_eq!(
                    serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap(),
                    body["result"]
                );
                assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
                break;
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn sink_completion_names_the_published_output_arrival() {
    let scratch = tempfile::tempdir().expect("temp data dir");
    let sessions_root = scratch.path().join("sessions");
    let mut child = spawn_mag(scratch.path(), Some(&sessions_root)).await;
    let (mut stdin, mut reader) =
        regression_conversation_process::attach(&mut child, "chatgpt-provider", None);
    let ready = read_outgoing(&mut reader, "system ready").await;
    assert!(matches!(ready.body, Body::System(SystemBody::Ready { .. })));
    write_env(
        &mut stdin,
        Envelope::system(
            PluginName::engine(),
            Timestamp::now(),
            SystemBody::ReadyOk {
                engine_version: "test".into(),
            },
        ),
    )
    .await;

    let text = json!({"kind":"primitive", "name":"String"});
    let type_id = mag::json::concrete_type_from_json(&text)
        .unwrap()
        .stable_id();
    let input = json!({
        "endpoint":{"constructor":"ActorEndpoint","value":{"id":"sink"}},
        "wire":"mag.Text", "type":text, "type_id":type_id.as_str(),
    });
    let unit = json!({"kind":"primitive", "name":"Unit"});
    let unit_id = mag::json::concrete_type_from_json(&unit)
        .unwrap()
        .stable_id();
    let output = json!({
        "endpoint":input["endpoint"], "wire":"mag.Unit", "type":unit, "type_id":unit_id.as_str(),
    });
    send_event(
        &mut stdin,
        json!({
            "kind":"mag.execute", "id":"exec-sink", "run_id":RUN_NAME, "session_id":SESSION_ID,
            "artifact":{"format":"nefor.mag", "version":4, "kind":"program", "program":{
                "initial":{"types":{(type_id.as_str()):text, (unit_id.as_str()):unit}, "routes":[], "kills":[],
                    "nodes":[{"path":["sink"], "members":["sink"]}],
                    "result":{"from":{"type":unit, "type_id":unit_id.as_str(),
                        "leaves":[{"port":output, "steps":[]}], "through":[]}},
                    "actors":[{"id":"sink", "factory":"sink", "type_arguments":[text],
                        "input":input, "outputs":[output], "params":{"$mag":"packed-value", "value":{}}}],
                    "messages":[{"to":input, "transforms":[], "semantic_type":text,
                        "semantic_type_id":type_id.as_str(), "content":{"$mag":"packed-value",
                            "value":{"kind":"mag.Text", "value":"sink answer"}}}]},
                "operations":[]}}
        })
        .as_object()
        .unwrap()
        .clone(),
    )
    .await;

    let mut sink_arrival = None;
    let mut completion = None;
    loop {
        let outgoing = read_outgoing(&mut reader, "sink completion").await;
        let Some(body) = event_body(&outgoing) else {
            continue;
        };
        match body_kind(body) {
            Some("mag.error" | "mag.run_failed") => panic!("sink failed: {body:?}"),
            Some("mag.arrival") if body["from"] == "sink" && body["wire"] == "mag.Text" => {
                assert!(sink_arrival.replace(body.clone()).is_none());
            }
            Some("mag.run_complete") => {
                let arrival = sink_arrival
                    .as_ref()
                    .expect("sink arrival precedes completion");
                assert_eq!(body["from"], "sink");
                assert_eq!(body["result"]["arrival_id"], arrival["arrival_id"]);
                assert!(
                    arrival["observation_seq"].as_u64().unwrap()
                        < body["observation_seq"].as_u64().unwrap()
                );
                assert_eq!(body["persisted"], true);
                let ordinal = arrival["arrival_id"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("arrival:")
                    .unwrap();
                let dir = sessions_root
                    .join(SESSION_ID)
                    .join("mag/runs")
                    .join(RUN_NAME);
                let path = dir.join(format!("@arrival-{ordinal}.output"));
                assert_eq!(body["output_path"], path.to_str().unwrap());
                let stored: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                assert_eq!(stored["arrival_id"], arrival["arrival_id"]);
                assert_eq!(stored["value"], arrival["value"]["value"]);
                assert_eq!(stored["value"], body["result"]["value"]);
                assert_eq!(stored["value"], "sink answer");
                assert!(!dir.join("@result.output").exists());
                assert!(completion.replace(body.clone()).is_none());
            }
            Some("mag.run_result") => {
                let completion = completion.expect("sink completion precedes execute reply");
                assert_eq!(body["status"], "completed");
                assert_eq!(body["result"], completion["result"]);
                assert_eq!(body["output_path"], completion["output_path"]);
                break;
            }
            _ => {}
        }
    }
}

async fn assert_persisted_survivor(explicit_root: bool, shape: ResultShape) {
    let scratch = tempfile::tempdir().expect("temp data dir");
    let data_dir = scratch.path();
    let sessions_root = data_dir.join(if explicit_root {
        "custom sessions"
    } else {
        "inherited sessions"
    });
    let output_dir = sessions_root
        .join(SESSION_ID)
        .join("mag/runs")
        .join(RUN_NAME);
    let mut node_outputs = std::collections::BTreeMap::<String, Vec<_>>::new();

    let mut synthetic_result = None;
    let mut child = spawn_mag(data_dir, explicit_root.then_some(sessions_root.as_path())).await;
    let (mut stdin, mut reader) =
        regression_conversation_process::attach(&mut child, "chatgpt-provider", None);

    let stderr = child.stderr.take().expect("stderr");
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            eprintln!("[mag stderr] {line}");
        }
    });

    // Handshake.
    let ready = read_outgoing(&mut reader, "system ready").await;
    assert!(matches!(ready.body, Body::System(SystemBody::Ready { .. })));
    write_env(
        &mut stdin,
        Envelope::system(
            PluginName::engine(),
            Timestamp::now(),
            SystemBody::ReadyOk {
                engine_version: "test".into(),
            },
        ),
    )
    .await;

    // Start the run. Both agents register at apply; both `llm`s construct and
    // fire their first provider turn inside `start` (lazy construction), so two
    // bridged provider conversations (one per agent) reach the wire before any
    // reply.
    let mut execute = Map::new();
    execute.insert("kind".into(), Value::String("mag.execute".into()));
    execute.insert("id".into(), Value::String("exec-accept".into()));
    execute.insert("session_id".into(), Value::String(SESSION_ID.into()));
    // A hand-authored/custom caller may declare anything, but the kernel
    // assigns it the explicit untrusted/no-notice principal.
    execute.insert("principal".into(), Value::String("lead".into()));
    execute.insert("run_id".into(), Value::String(RUN_NAME.into()));
    execute.insert("run_name".into(), Value::String(RUN_NAME.into()));
    execute.insert("artifact".into(), two_agent_program(shape));
    send_event(&mut stdin, execute).await;

    // Deterministic event loop. Every action is a reply to an observed event;
    // nothing is timed.
    let mut saw_tool_arrival = false;
    let mut terminal_arrivals = std::collections::BTreeMap::new();
    let mut completion = None;
    let mut seen: Vec<String> = Vec::new();
    let mut ready_ids: Vec<String> = Vec::new();
    let mut provider_agents: std::collections::BTreeSet<String> = Default::default();
    let mut killed_ids: Vec<String> = Vec::new();
    let mut cancelled_request_id: Option<String> = None;
    let mut a2_pending_request: Option<String> = None;
    let mut a2_kill_sent = false;
    let mut a2_void_sent = false;
    let mut _retry_diagnostic_seen = false;
    let mut retry_marker_became_transcript = false;
    let request_kind = "conversation.provider.invoke.request";
    let mut provider_rounds = std::collections::HashMap::<String, usize>::new();
    let run_result;

    loop {
        let out = read_outgoing(&mut reader, "acceptance event").await;
        let body = match event_body(&out) {
            Some(b) => b.clone(),
            None => continue,
        };
        let kind = match body_kind(&body) {
            Some(k) => k.to_owned(),
            None => continue,
        };
        seen.push(kind.clone());

        if kind == "mag.arrival"
            && body["edge_id"]
                .as_str()
                .is_some_and(|edge| edge.starts_with("factory:"))
        {
            let node = body["from"].as_str().unwrap();
            let ordinal = body["arrival_id"]
                .as_str()
                .unwrap()
                .strip_prefix("arrival:")
                .unwrap();
            let path = output_dir.join(format!("@arrival-{ordinal}.output"));
            let bytes = std::fs::read(&path).unwrap_or_else(|err| panic!("{node} artifact: {err}"));
            node_outputs
                .entry(node.to_owned())
                .or_default()
                .push((path, bytes));
        }

        if kind == "mag.arrival" && body["from"] == "mag.result" {
            assert!(synthetic_result.replace(body.clone()).is_none());
        }
        if kind == "mag.arrival"
            && (body["from"] == "mag.result"
                || (body["from"] == "a1.llm" && body["wire"] == "nefor.agent.Result"))
        {
            let id = body["arrival_id"].as_str().unwrap().to_owned();
            let seq = body["observation_seq"].as_u64().unwrap();
            assert!(terminal_arrivals.insert(id, seq).is_none());
        }

        match kind.as_str() {
            "mag.run_complete" => {
                let id = body["result"]["arrival_id"].as_str().unwrap();
                let arrival_seq = terminal_arrivals
                    .get(id)
                    .expect("final output arrival is on the wire before run completion");
                assert!(*arrival_seq < body["observation_seq"].as_u64().unwrap());
                assert!(completion.replace(body).is_none());
            }
            "mag.error" => panic!("mag rejected acceptance request: {body:#?}"),
            "mag.run_started" => {
                assert_eq!(
                    body.get("principal").and_then(Value::as_str),
                    Some("untrusted"),
                    "custom execute is explicitly ineligible for instruction notices"
                );
            }
            "mag.arrival" if body["from"] == "a1.tool-result" => {
                assert_eq!(body["wire"], "generic-provider.ProviderOut");
                assert_eq!(body["value"]["kind"], "tool_result_status");
                let slots = body["value"]["value"]["content"].as_array().unwrap();
                assert_eq!(slots.len(), 1);
                assert_eq!(slots[0]["name"], "echo");
                assert_eq!(slots[0]["status"], "ok");
                assert!(!body["value"].to_string().contains("echo-ran"));
                saw_tool_arrival = true;
            }
            "mag.actor_ready" => {
                if let Some(id) = body.get("id").and_then(Value::as_str) {
                    ready_ids.push(id.to_owned());
                }
            }
            "mag.actor_killed" => {
                if let Some(id) = body.get("id").and_then(Value::as_str) {
                    killed_ids.push(id.to_owned());
                }
            }
            // Nothing subscribes to a bare `tool.invoke`: provider calls must
            // be bridged to completion.request, and tool calls to the gate.
            "tool.invoke" => {
                panic!(
                    "bare tool.invoke reached the wire (name {:?}) — every capability \
                     invoke must be bridged (provider → completion.request, tool → {GATE}.tool.invoke)",
                    body.get("name")
                );
            }
            // a1's tool call (from a1.run-tool), rewritten onto the gate's
            // contract with the payload unwrapped and the kernel correlation id
            // as the outer id. Answer like the gate does: a broadcast
            // `tool.result` keyed by that id.
            k if k == format!("{GATE}.tool.invoke") => {
                let name = body.get("name").and_then(Value::as_str).unwrap_or("");
                assert_eq!(name, "echo", "unexpected gated tool invoke: {name}");
                let req_id = body
                    .get("id")
                    .and_then(Value::as_str)
                    .expect("gate invoke carries the kernel correlation id")
                    .to_owned();
                assert_eq!(
                    body.get("invocation")
                        .and_then(|invocation| invocation.get("principal"))
                        .and_then(Value::as_str),
                    Some("untrusted"),
                    "direct execute capabilities cannot mint lead/subagent notices"
                );
                // The double-wrapped kernel payload was unwrapped: `args` is the
                // tool's own args, not `{ name, args, allowlist, approval_policy }`.
                let args = body.get("args").and_then(Value::as_object).expect("args");
                assert_eq!(
                    args.get("text").and_then(Value::as_str),
                    Some("hi"),
                    "gate invoke carries the unwrapped tool args; got {args:?}"
                );
                assert!(
                    !args.contains_key("args"),
                    "gate invoke args must be unwrapped, not the kernel's double-wrap"
                );
                send_event(&mut stdin, tool_result(&req_id, json!("echo-ran"))).await;
            }
            // Provider requests carry their complete history. The fixture derives
            // the logical turn from that observed history, while treating the
            // request_id as an opaque correlation token.
            k if k == request_kind => {
                let request_id = body
                    .get("request_id")
                    .and_then(Value::as_str)
                    .expect("provider invoke carries request_id")
                    .to_owned();
                assert!(
                    body.get("messages").is_none(),
                    "thin invoke carries no transcript"
                );
                assert!(
                    body.get("system").is_none(),
                    "thin invoke carries no system prompt"
                );
                let actor = body
                    .get("invocation")
                    .and_then(|invocation| invocation.get("actor_id"))
                    .and_then(Value::as_str)
                    .expect("provider invocation identifies the actor")
                    .to_owned();
                let round = provider_rounds.entry(actor.clone()).or_default();
                *round += 1;

                match (actor.as_str(), *round) {
                    ("a1.llm", 1) => {
                        provider_agents.insert("a1".to_owned());
                        send_event(
                            &mut stdin,
                            completion_event(
                                &request_id,
                                "retry_decision",
                                json!({
                                    "retry": true,
                                    "retry_reason": "retryable_pre_output_failure",
                                    "error": "retry-marker"
                                })
                                .as_object()
                                .expect("retry diagnostic fields")
                                .clone(),
                            ),
                        )
                        .await;
                        send_event(
                            &mut stdin,
                            completion_event(
                                &request_id,
                                "tool_call",
                                json!({ "id": "c1", "name": "echo", "arguments": { "text": "hi" } })
                                    .as_object()
                                    .expect("tool call fields")
                                    .clone(),
                            ),
                        )
                        .await;
                        send_event(
                            &mut stdin,
                            completed(
                                &request_id,
                                json!({ "text": "", "finish_reason": "tool_calls" }),
                            ),
                        )
                        .await;
                    }
                    ("a1.llm", 2) => {
                        send_event(
                            &mut stdin,
                            completion_event(
                                &request_id,
                                "text_delta",
                                json!({ "text": "final-" })
                                    .as_object()
                                    .expect("delta fields")
                                    .clone(),
                            ),
                        )
                        .await;
                        send_event(
                            &mut stdin,
                            completed(
                                &request_id,
                                json!({ "text": "final-a1", "finish_reason": "stop" }),
                            ),
                        )
                        .await;
                    }
                    ("a2.llm", 1) => {
                        provider_agents.insert("a2".to_owned());
                        a2_pending_request = Some(request_id);
                        if !a2_kill_sent {
                            a2_kill_sent = true;
                            let mut apply = Map::new();
                            apply.insert("kind".into(), Value::String("mag.apply".into()));
                            apply.insert("id".into(), Value::String("kill-a2".into()));
                            apply.insert(
                                "artifact".into(),
                                json!({
                                    "format": "nefor.mag",
                                    "version": 4,
                                    "kind": "delta",
                                    "delta": {
                                        "types": {},
                                        "actors": [], "routes": [],
                                        "messages": [],
                                        "kills": ["a2.llm", "a2.run-tool", "a2.tool-result"],
                                        "nodes": []
                                    }
                                }),
                            );
                            send_event(&mut stdin, apply).await;
                        }
                    }
                    other => panic!("unexpected provider invocation {other:?}: {body:?}"),
                }
            }
            "conversation.provider.cancel.request" => {
                let request_id = body
                    .get("request_id")
                    .and_then(Value::as_str)
                    .expect("completion.cancel carries request_id")
                    .to_owned();
                assert_eq!(
                    a2_pending_request.as_deref(),
                    Some(request_id.as_str()),
                    "cancel correlates exactly to a2's observed request_id"
                );
                cancelled_request_id = Some(request_id.clone());
                if !a2_void_sent {
                    a2_void_sent = true;
                    send_event(
                        &mut stdin,
                        completion_event(
                            &request_id,
                            "error",
                            json!({ "message": "interrupted" })
                                .as_object()
                                .expect("error fields")
                                .clone(),
                        ),
                    )
                    .await;
                }
            }
            "conversation.fact.append" => {
                let fact = body
                    .get("fact")
                    .and_then(Value::as_object)
                    .expect("conversation fact");
                match fact.get("kind").and_then(Value::as_str) {
                    Some("retry_started") => {
                        assert_eq!(
                            fact.get("reason").and_then(Value::as_str),
                            Some("retry-marker")
                        );
                        assert_eq!(
                            fact.get("provenance")
                                .and_then(|value| value.get("kind"))
                                .and_then(Value::as_str),
                            Some("retry_decision")
                        );
                        _retry_diagnostic_seen = true;
                    }
                    Some("content_chunk_appended") => {
                        retry_marker_became_transcript |= fact
                            .get("chunk")
                            .and_then(|value| value.get("data"))
                            .and_then(Value::as_str)
                            .is_some_and(|text| text.contains("retry-marker"));
                    }
                    _ => {}
                }
            }
            "mag.run_result" => {
                let completion = completion.expect("run completion precedes execute reply");
                assert_eq!(body["result"], completion["result"]);
                assert_eq!(body["output_path"], completion["output_path"]);
                run_result = body;
                break;
            }
            _ => {}
        }
    }

    assert!(
        !retry_marker_became_transcript,
        "provider retry diagnostics stay out of assistant transcript content"
    );

    assert!(
        saw_tool_arrival,
        "tool continuation publishes a persistable arrival"
    );

    // The provider request remained open after the non-terminal diagnostic:
    // its following tool call and completion drove the agent to a final result.
    // ── SIX STEPS #1: two agents in one graph. ──────────────────────────────
    assert!(
        ready_ids.iter().any(|id| id == "a1.llm") && ready_ids.iter().any(|id| id == "a2.llm"),
        "both agents' llm actors readied; saw {ready_ids:?}; terminal={run_result:?}"
    );
    assert_eq!(
        provider_agents.iter().cloned().collect::<Vec<_>>(),
        vec!["a1".to_owned(), "a2".to_owned()],
        "both agents ran their loop and issued a provider request"
    );

    // ── SIX STEPS #2: load/start lifecycle events reached the wire. ─────────
    for expected in [
        "mag.run_started",
        "mag.actor_ready",
        "mag.modification_applied",
    ] {
        assert!(
            seen.iter().any(|k| k == expected),
            "lifecycle event {expected} on the wire; saw {seen:?}"
        );
    }

    // ── SIX STEPS #3: the survivor's every node output persisted, typed per
    //    the declared contracts (llm ToolCalls/Result, run-tool ToolHandle,
    //    tool-result ProviderInput). ─────────────────────────────────────────────
    let model = &node_outputs["a1.llm"];
    assert!(
        model.len() >= 2,
        "ordinary built-in LLM emitted more than once"
    );
    let mut paths = std::collections::BTreeSet::new();
    for (path, bytes) in node_outputs.values().flatten() {
        assert!(paths.insert(path), "one file per emission");
        assert_eq!(std::fs::read(path).unwrap(), *bytes, "reopen earlier bytes");
    }
    assert!(node_outputs.contains_key("a1.run-tool"));
    let tool_output = std::str::from_utf8(&node_outputs["a1.tool-result"][0].1).unwrap();
    assert_eq!(tool_output.matches("echo-ran").count(), 1);
    assert!(
        !tool_output.contains("\"output\""),
        "persisted ProviderOut has no raw result"
    );

    // ── SIX STEPS #4: a2 killed mid-flight; cancellation correlated by the
    //    exact request_id; late terminal error voided (no a2 node output). ───
    let cancelled = cancelled_request_id.as_deref().unwrap_or_else(|| {
        panic!("the in-flight provider request's cancellation reached the wire; saw {seen:?}")
    });
    assert_eq!(
        Some(cancelled),
        a2_pending_request.as_deref(),
        "completion.cancel preserves the observed provider request_id"
    );
    assert!(
        killed_ids.iter().any(|id| id == "a2.llm"),
        "a2.llm killed (mag.actor_killed); saw {killed_ids:?}"
    );
    assert!(
        a2_void_sent,
        "a2's late provider reply was delivered to be voided"
    );
    for node in ["a2.llm", "a2.run-tool", "a2.tool-result"] {
        assert!(
            !node_outputs.contains_key(node),
            "killed agent produced no output: {node}"
        );
    }

    // ── SIX STEPS #5: the result boundary received the survivor's result. ──
    assert_eq!(
        run_result.get("status").and_then(Value::as_str),
        Some("completed"),
        "the run completed on the surviving agent"
    );
    assert_eq!(
        run_result.get("in_reply_to").and_then(Value::as_str),
        Some("exec-accept"),
        "run_result correlates to the execute request"
    );
    let expected = match shape {
        ResultShape::Direct => json!({"constructor":"Ok", "value":"final-a1"}),
        ResultShape::Unwrap => json!("final-a1"),
        ResultShape::Tuple | ResultShape::List => json!(["final-a1", "final-a1"]),
    };
    let inline = &run_result["result"];
    assert_eq!(inline["kind"], "out");
    assert_eq!(inline["value"], expected);
    let result_path = run_result
        .get("output_path")
        .and_then(Value::as_str)
        .expect("run_result carries the result actor output PATH");
    assert_eq!(run_result.get("persisted"), Some(&Value::Bool(true)));
    assert!(std::path::Path::new(result_path).starts_with(&sessions_root));
    let (node_path, node_bytes) = model.last().unwrap();
    let node_payload: Value = serde_json::from_slice(node_bytes).unwrap();
    assert_eq!(node_payload["kind"], "nefor.agent.Result");
    assert_eq!(
        node_payload["value"],
        json!({"constructor":"Ok", "value":"final-a1"})
    );
    let result_path = std::path::Path::new(result_path);
    let result_bytes = std::fs::read(result_path).expect("read terminal occurrence");
    match shape {
        ResultShape::Direct => {
            assert!(synthetic_result.is_none());
            assert_eq!(result_path, node_path);
            assert_eq!(&result_bytes, node_bytes);
            assert_eq!(inline["arrival_id"], node_payload["arrival_id"]);
        }
        _ => {
            let arrival = synthetic_result.expect("kernel result published its own arrival");
            let ordinal = arrival["arrival_id"]
                .as_str()
                .unwrap()
                .strip_prefix("arrival:")
                .unwrap();
            assert_eq!(
                result_path,
                output_dir.join(format!("@arrival-{ordinal}.output"))
            );
            assert_ne!(result_path, node_path);
            assert_ne!(arrival["arrival_id"], node_payload["arrival_id"]);
            assert_eq!(arrival["arrival_id"], inline["arrival_id"]);
            assert_eq!(arrival["value"]["value"], expected);
            assert_eq!(
                serde_json::from_slice::<Value>(&result_bytes).unwrap(),
                *inline
            );
        }
    }
    assert!(!output_dir.join("@result.output").exists());
    assert!(!data_dir.join("sessions").exists());
    if explicit_root {
        assert!(!data_dir.join("inherited sessions").exists());
    }

    // ── SIX STEPS #6: only the kernel's own wire vocabulary appears — the
    //    legacy dag.* / graph.* kinds died with the reasoner-graph plugin and
    //    must not regrow. ──────────────────────────────────────────────────
    let legacy_events: Vec<&String> = seen
        .iter()
        .filter(|k| k.starts_with("dag.") || k.starts_with("graph."))
        .collect();
    assert!(
        legacy_events.is_empty(),
        "legacy dag.*/graph.* kinds must not appear; saw {legacy_events:?}"
    );

    // Teardown.
    write_env(
        &mut stdin,
        Envelope::system(
            PluginName::engine(),
            Timestamp::now(),
            SystemBody::Shutdown {
                reason: None,
                grace_ms: None,
            },
        ),
    )
    .await;
    drop(stdin);
    let _ = timeout(Duration::from_secs(10), child.wait()).await;
}

fn git<const N: usize>(cwd: &std::path::Path, args: [&str; N]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .expect("git executes");
    assert!(
        output.status.success(),
        "git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git output is UTF-8")
        .trim()
        .to_owned()
}

fn worktree_program(operation: &str, repository: &str, path: &str, branch: &str) -> String {
    let constructor = match operation {
        "create" => format!(
            "nefor.worktree.create(\"workspace\", nefor.worktree.CreateSpec {{repository: {repository:?}, path: {path:?}, branch: {branch:?}, base: \"main\"}})"
        ),
        "open" => format!(
            "nefor.worktree.open(\"workspace\", nefor.worktree.OpenSpec {{repository: {repository:?}, path: {path:?}, branch: {branch:?}}})"
        ),
        _ => panic!("unsupported worktree operation {operation}"),
    };
    format!(
        r#"import nefor.artifact.{{}}
import nefor.graph.{{}}
import nefor.worktree.{{}}

let start = nefor.graph.source("start", nil)
let workspace = {constructor}
let result = nefor.graph.output_for("result", workspace)

nefor.artifact.compile((|graph| => nefor.graph.add_edges(graph, [
  nefor.graph.edge(start, workspace),
  nefor.graph.edge(workspace, result),
])): fn(nefor.graph.Graph) -> nefor.graph.Graph)"#
    )
}

async fn load_worktree_program(
    reader: &mut ProcessReader,
    stdin: &mut ChildStdin,
    id: &str,
    source_dir: &std::path::Path,
    entry: &str,
) -> Value {
    let lib_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib");
    let config_lib_root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/nefor-agent/mag/lib");
    send_event(
        stdin,
        json!({
            "kind": "mag.load",
            "id": id,
            "source_dir": source_dir,
            "entry": entry,
            "module_roots": [lib_root, config_lib_root],
        })
        .as_object()
        .expect("load body")
        .clone(),
    )
    .await;
    loop {
        let outgoing = read_outgoing(reader, id).await;
        let Some(body) = event_body(&outgoing) else {
            continue;
        };
        if body.get("in_reply_to").and_then(Value::as_str) == Some(id) {
            assert_eq!(
                body_kind(body),
                Some("mag.loaded"),
                "worktree program must load: {body:#?}"
            );
            return body.get("artifact").expect("loaded artifact").clone();
        }
    }
}

async fn execute_worktree_program(
    reader: &mut ProcessReader,
    stdin: &mut ChildStdin,
    id: &str,
    artifact: Value,
) -> Map<String, Value> {
    send_event(
        stdin,
        json!({
            "kind": "mag.execute",
            "id": id,
            "session_id": "worktree-acceptance",
            "principal": "lead",
            "conversation_id": "acceptance-conversation",
            "run_id": id,
            "run_name": id,
            "artifact": artifact,
        })
        .as_object()
        .expect("execute body")
        .clone(),
    )
    .await;

    loop {
        let outgoing = read_outgoing(reader, id).await;
        let Some(body) = event_body(&outgoing) else {
            continue;
        };
        match body_kind(body) {
            Some("action.request") => {
                let request_id = body.get("id").and_then(Value::as_str).expect("tool id");
                let name = body
                    .get("operation")
                    .and_then(Value::as_str)
                    .expect("operation");
                let args = body.get("args").cloned().expect("tool args");
                let output = match name {
                    git_worktree_plugin::CREATE_CAPABILITY => {
                        let spec = serde_json::from_value(args).expect("create spec");
                        match git_worktree_plugin::create(&spec) {
                            Ok(worktree) => json!({"ok": true, "worktree": worktree}),
                            Err(error) => json!({"ok": false, "error": error}),
                        }
                    }
                    git_worktree_plugin::OPEN_CAPABILITY => {
                        let spec = serde_json::from_value(args).expect("open spec");
                        match git_worktree_plugin::open(&spec) {
                            Ok(worktree) => json!({"ok": true, "worktree": worktree}),
                            Err(error) => json!({"ok": false, "error": error}),
                        }
                    }
                    other => panic!("unexpected worktree tool {other}"),
                };
                send_event(
                    stdin,
                    Map::from_iter([
                        ("kind".into(), json!("action.result")),
                        ("caller".into(), json!("mag")),
                        ("id".into(), json!(request_id)),
                        ("output".into(), output),
                    ]),
                )
                .await;
            }
            Some("mag.run_result")
                if body.get("in_reply_to").and_then(Value::as_str) == Some(id) =>
            {
                return body.clone();
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn worktree_create_persists_opens_and_rejects_implicit_reuse() {
    let root = std::env::temp_dir().join(format!("mag-worktree-acceptance-{}", std::process::id()));
    std::fs::remove_dir_all(&root).ok();
    let repository = root.join("repo");
    let sources = root.join("sources");
    let data_dir = root.join("data");
    let worktree = root.join("worktrees/topic");
    std::fs::create_dir_all(&repository).expect("repository directory");
    std::fs::create_dir_all(&sources).expect("source directory");
    std::fs::create_dir_all(worktree.parent().expect("worktree parent")).expect("worktree parent");
    std::fs::create_dir_all(&data_dir).expect("data directory");
    git(&repository, ["init", "-b", "main"]);
    git(&repository, ["config", "user.email", "test@example.com"]);
    git(&repository, ["config", "user.name", "Test"]);
    std::fs::write(repository.join("README.md"), "base\n").expect("seed repository");
    git(&repository, ["add", "README.md"]);
    git(&repository, ["commit", "-m", "base"]);

    let repository_text = repository.to_string_lossy();
    let worktree_text = worktree.to_string_lossy();
    std::fs::write(
        sources.join("create.mag"),
        worktree_program("create", &repository_text, &worktree_text, "topic"),
    )
    .expect("create program");
    std::fs::write(
        sources.join("open.mag"),
        worktree_program("open", &repository_text, &worktree_text, "topic"),
    )
    .expect("open program");

    let mut child = spawn_mag(&data_dir, None).await;
    let (mut stdin, mut reader) =
        regression_conversation_process::attach(&mut child, "chatgpt-provider", None);
    let ready = read_outgoing(&mut reader, "system ready").await;
    assert!(matches!(ready.body, Body::System(SystemBody::Ready { .. })));
    write_env(
        &mut stdin,
        Envelope::system(
            PluginName::engine(),
            Timestamp::now(),
            SystemBody::ReadyOk {
                engine_version: "test".into(),
            },
        ),
    )
    .await;

    let create_artifact = load_worktree_program(
        &mut reader,
        &mut stdin,
        "load-create",
        &sources,
        "create.mag",
    )
    .await;
    let created = execute_worktree_program(
        &mut reader,
        &mut stdin,
        "execute-create",
        create_artifact.clone(),
    )
    .await;
    assert_eq!(
        created.get("status").and_then(Value::as_str),
        Some("completed")
    );
    let canonical_worktree = std::fs::canonicalize(&worktree).expect("canonical worktree");
    assert_eq!(
        created
            .get("result")
            .and_then(|result| result.get("value"))
            .and_then(|result| result.get("path"))
            .and_then(Value::as_str),
        Some(canonical_worktree.to_string_lossy().as_ref())
    );
    assert!(worktree.is_dir(), "worktree persists after run completion");

    std::fs::write(worktree.join("dirty.txt"), "in progress\n").expect("dirty worktree");
    let open_artifact =
        load_worktree_program(&mut reader, &mut stdin, "load-open", &sources, "open.mag").await;
    let opened =
        execute_worktree_program(&mut reader, &mut stdin, "execute-open", open_artifact).await;
    assert_eq!(
        opened.get("status").and_then(Value::as_str),
        Some("completed")
    );
    let opened_head = opened
        .get("result")
        .and_then(|result| result.get("value"))
        .and_then(|worktree| worktree.get("head"))
        .and_then(Value::as_str);
    let current_head = git(&worktree, ["rev-parse", "HEAD"]);
    assert_eq!(opened_head, Some(current_head.as_str()));
    assert!(
        worktree.join("dirty.txt").exists(),
        "open preserves dirty state"
    );

    let collision = execute_worktree_program(
        &mut reader,
        &mut stdin,
        "execute-create-again",
        create_artifact,
    )
    .await;
    assert_eq!(
        collision.get("status").and_then(Value::as_str),
        Some("failed")
    );
    assert!(
        collision
            .get("error")
            .and_then(Value::as_str)
            .is_some_and(|error| error.contains("worktree path already exists")),
        "collision failure must explain that implicit reuse was rejected: {collision:#?}"
    );
    assert!(
        worktree.is_dir(),
        "failed create does not remove the existing worktree"
    );

    write_env(
        &mut stdin,
        Envelope::system(
            PluginName::engine(),
            Timestamp::now(),
            SystemBody::Shutdown {
                reason: None,
                grace_ms: None,
            },
        ),
    )
    .await;
    drop(stdin);
    let _ = timeout(Duration::from_secs(10), child.wait()).await;
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn project_build_process_restart_hit_and_cold_load_equivalence() {
    let project = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("mag.toml"), "version = 1\n").unwrap();
    std::fs::write(
        project.path().join("main.json"),
        r#"{"format":"nefor.mag","version":4,"kind":"delta","delta":{"types":{},"actors":[],"routes":[],"messages":[],"nodes":[],"kills":[]}}"#,
    )
    .unwrap();
    std::fs::write(
        project.path().join("main.mag"),
        "artifact(read_json(\"main.json\"))",
    )
    .unwrap();
    let mut previous = None;
    for status in ["miss", "hit"] {
        let data = tempfile::tempdir().unwrap();
        let mut child = spawn_mag(data.path(), None).await;
        let (mut stdin, mut reader) =
            regression_conversation_process::attach(&mut child, "chatgpt-provider", None);
        assert!(matches!(
            read_outgoing(&mut reader, "ready").await.body,
            Body::System(SystemBody::Ready { .. })
        ));
        write_env(
            &mut stdin,
            Envelope::system(
                PluginName::engine(),
                Timestamp::now(),
                SystemBody::ReadyOk {
                    engine_version: "test".into(),
                },
            ),
        )
        .await;
        for kind in ["mag.build", "mag.load"] {
            send_event(
                &mut stdin,
                json!({"kind":kind, "id":"project-build",
                "project_root":project.path(), "source_dir":project.path(),
                "entry":"main.mag", "cache_dir":cache.path()})
                .as_object()
                .unwrap()
                .clone(),
            )
            .await;
            let reply = loop {
                let outgoing = read_outgoing(&mut reader, "compiled").await;
                if let Some(body) = event_body(&outgoing) {
                    if body.get("in_reply_to").and_then(Value::as_str) == Some("project-build") {
                        break body.clone();
                    }
                }
            };
            assert_eq!(reply["kind"], "mag.loaded", "{reply:?}");
            if kind == "mag.build" {
                assert_eq!(reply["build"]["status"], status);
            } else {
                assert!(!reply.contains_key("build"));
            }
            let result = (reply["artifact"].clone(), reply["hash"].clone());
            if let Some(previous) = &previous {
                assert_eq!(&result, previous);
            }
            previous = Some(result);
        }
        child.kill().await.unwrap();
        child.wait().await.unwrap();
    }
}

#[tokio::test]
async fn authored_tools_waits_for_out_of_order_gate_replies() {
    check_authored_tools(false, "echo", GATE).await;
}

#[tokio::test]
async fn authored_tools_sends_an_explicit_empty_scope() {
    check_authored_tools(true, "echo", GATE).await;
}

#[tokio::test]
async fn standalone_file_tools_accept_correlated_non_gate_results() {
    check_authored_tools(false, "read_file", "legacy-files").await;
}

async fn check_authored_tools(empty_scope: bool, tool: &str, result_source: &str) {
    let batch = include_str!("fixtures/tools-node/batch.mag");
    let batch = if empty_scope {
        batch.replace("tools: [\"echo\"]", "tools: []")
    } else {
        batch.replace("echo", tool)
    };
    run_authored_tools(&batch, empty_scope, None, tool, result_source).await;
}

#[tokio::test]
async fn raw_tools_without_scope_fails_before_dispatch() {
    run_authored_tools(
        include_str!("fixtures/tools-node/missing-scope.mag"),
        false,
        Some("provide an explicit list of tool names"),
        "echo",
        GATE,
    )
    .await;
}

#[tokio::test]
async fn raw_tools_with_empty_object_scope_fails_before_dispatch() {
    run_authored_tools(
        include_str!("fixtures/tools-node/object-scope.mag"),
        false,
        Some("provide an explicit list of tool names (use [] for no tools)"),
        "echo",
        GATE,
    )
    .await;
}

#[tokio::test]
async fn authored_non_object_arguments_settle_without_dispatch() {
    run_authored_tools(
        include_str!("fixtures/tools-node/batch.mag"),
        false,
        Some("Tool arguments must be a JSON object"),
        "echo",
        GATE,
    )
    .await;
}

async fn run_authored_tools(
    batch: &str,
    empty_scope: bool,
    rejection: Option<&str>,
    tool: &str,
    result_source: &str,
) {
    let temp = tempfile::tempdir().expect("create test directory");
    let project = temp.path().join("project");
    std::fs::create_dir(&project).expect("create MAG project");
    for (name, content) in [
        ("mag.toml", "version = 1\n"),
        ("batch.mag", batch),
        ("first.json", include_str!("fixtures/tools-node/first.json")),
        (
            "second.json",
            include_str!("fixtures/tools-node/second.json"),
        ),
        ("third.json", include_str!("fixtures/tools-node/third.json")),
    ] {
        std::fs::write(project.join(name), content).expect("write MAG input");
    }
    let invalid_args = rejection.is_some_and(|message| message.starts_with("Tool arguments"));
    if invalid_args {
        for (file, contents) in [
            ("first.json", "[]"),
            ("second.json", "7"),
            ("third.json", "null"),
        ] {
            std::fs::write(project.join(file), contents).unwrap();
        }
    }
    let mut child = spawn_mag(temp.path(), None).await;
    let (mut stdin, mut reader) =
        regression_conversation_process::attach(&mut child, PROVIDER, None);
    let ready = read_outgoing(&mut reader, "system ready").await;
    assert!(matches!(ready.body, Body::System(SystemBody::Ready { .. })));
    write_env(
        &mut stdin,
        Envelope::system(
            PluginName::engine(),
            Timestamp::now(),
            SystemBody::ReadyOk {
                engine_version: "test".into(),
            },
        ),
    )
    .await;
    let object = |v: Value| v.as_object().expect("event object").clone();
    send_event(
        &mut stdin,
        object(json!({
            "kind": "mag.build", "id": "build-tools", "project_root": project,
            "cache_dir": temp.path().join("cache"), "entry": "batch.mag",
            "module_roots": [
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib"),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/nefor-agent/mag/lib"),
        ],
        })),
    )
    .await;
    let loaded = loop {
        let outgoing = read_outgoing(&mut reader, "mag.loaded").await;
        let body = event_body(&outgoing).expect("build event");
        if body_kind(body) == Some("mag.hello") {
            continue;
        }
        assert_eq!(body_kind(body), Some("mag.loaded"), "{body:?}");
        break body["artifact"].clone();
    };
    send_event(
        &mut stdin,
        object(json!({
            "kind": "mag.execute", "id": "exec-tools", "session_id": SESSION_ID,
            "run_id": "standalone-tools", "artifact": loaded,
        })),
    )
    .await;

    if let Some(expected) = rejection {
        loop {
            let outgoing = read_outgoing(&mut reader, "tools error result").await;
            let body = event_body(&outgoing).expect("runtime event");
            let kind = body_kind(body).expect("event kind");
            assert_ne!(
                kind,
                format!("{GATE}.tool.invoke"),
                "invalid input dispatched: {body:?}"
            );
            match kind {
                "mag.run_failed" => {
                    assert!(
                        !invalid_args && format!("{body:?}").contains(expected),
                        "{body:?}"
                    );
                    return;
                }
                "mag.run_result" => {
                    assert!(invalid_args, "missing scope succeeded: {body:?}");
                    let slots = body["result"]["value"]["results"]
                        .as_array()
                        .expect("ordered slots");
                    assert_eq!(slots.len(), 3);
                    for (slot, id) in slots.iter().zip(["call-a", "call-b", "call-c"]) {
                        assert_eq!(slot["id"], id);
                        assert!(slot["error"].as_str().unwrap().contains(expected));
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    let mut ids = std::collections::BTreeMap::new();
    // Check the approval marker after settlement so red proves the reply was ignored.
    let mut prepared = false;
    while ids.len() < 3 {
        let outgoing = read_outgoing(&mut reader, "tool invocation").await;
        let body = event_body(&outgoing).expect("runtime event");
        match body_kind(body).expect("event kind") {
            k if k == format!("{GATE}.tool.invoke") => {
                assert_eq!(body["name"], tool);
                assert_eq!(body["invocation"]["capability_id"], body["id"]);
                assert_eq!(body["from"], "execute");
                assert_eq!(body["invocation"]["actor_id"], body["from"]);
                prepared |= body.contains_key("file_approval");
                assert_eq!(
                    body["allowlist"],
                    if empty_scope {
                        json!([])
                    } else {
                        json!([tool])
                    }
                );
                assert_eq!(body["approval_policy"], "ReadOnly");
                assert!(!body.contains_key("request_local_tools"));
                assert!(!body.contains_key("workflow_node"));
                let slot = body["args"]["slot"].as_u64().expect("authored args");
                assert!(ids
                    .insert(slot, body["id"].as_str().expect("gate id").to_owned())
                    .is_none());
            }
            "mag.run_result" | "mag.run_failed" | "conversation.provider.invoke.request" => {
                panic!("unexpected event before gate replies: {body:?}");
            }
            _ => {}
        }
    }
    let mut terminal_observation = false;
    for slot in [3, 2, 1] {
        let mut reply = tool_result(&ids[&slot], json!(format!("reply-{slot}")));
        if empty_scope {
            reply.remove("output");
            reply.insert("error".into(), json!("echo is outside the tool scope"));
        } else if slot == 2 {
            reply.remove("output");
            reply.insert("error".into(), json!("gate rejected slot 2"));
        }
        write_env(
            &mut stdin,
            Envelope::event(
                PluginName::new(result_source).expect("tool result source"),
                Timestamp::now(),
                reply,
            ),
        )
        .await;
        // Pong is an input-processing barrier: a premature handle/result would
        // appear before it, without relying on a timeout for absence.
        let ping = format!("after-slot-{slot}");
        send_event(&mut stdin, object(json!({"kind":"mag.ping", "id": ping}))).await;
        loop {
            let outgoing = read_outgoing(&mut reader, "batch result or pong").await;
            let body = event_body(&outgoing).expect("runtime event");
            match body_kind(body).expect("event kind") {
                "mag.diagnostic" if body["diagnostic"]["kind"] == "unused_tool_results" => {
                    panic!("terminal leaf consumes this batch: {body:?}");
                }
                "mag.run_complete" => {
                    assert_eq!(body["result"]["kind"], "tool_result_status");
                    assert!(body["result"]["value"]["results"][0]
                        .get("output")
                        .is_none());
                    terminal_observation = true;
                }
                "mag.run_failed" => panic!("tools run failed: {body:?}"),
                "mag.pong" => {
                    assert_ne!(slot, 1, "final reply did not settle the batch");
                    break;
                }
                "mag.run_result" => {
                    assert_eq!(slot, 1, "result escaped before all slots settled");
                    assert!(terminal_observation);
                    assert!(
                        !prepared,
                        "standalone calls must not request prepared file approval"
                    );
                    assert_eq!(body["status"], "completed");
                    assert_eq!(
                        body["result"]["value"]["results"],
                        if empty_scope {
                            json!([
                                {"id": "call-a", "name": "echo", "error": "echo is outside the tool scope"},
                                {"id": "call-b", "name": "echo", "error": "echo is outside the tool scope"},
                                {"id": "call-c", "name": "echo", "error": "echo is outside the tool scope"},
                            ])
                        } else {
                            json!([
                                {"id": "call-a", "name": tool, "output": "reply-1"},
                                {"id": "call-b", "name": tool, "error": "gate rejected slot 2"},
                                {"id": "call-c", "name": tool, "output": "reply-3"},
                            ])
                        }
                    );
                    return;
                }
                _ => {}
            }
        }
    }
    unreachable!("last reply must produce a result");
}

const MODEL_NODE: &str = include_str!("fixtures/model-node/main.mag");

enum ModelCase {
    BuildError {
        source: String,
        expected: &'static str,
    },
    ToolRounds,
    TypedPrompt,
    SplitPorts {
        staged: bool,
        cancel: bool,
    },
    TwoModels,
    BadFeedback(Value, &'static str),
    PromptOnly,
    UnexpectedExternalTool,
}

#[tokio::test]
async fn raw_model_rejects_missing_feedback_even_when_both_outputs_are_covered() {
    check_authored_model(ModelCase::BuildError {
        source: include_str!("fixtures/model-node/missing-feedback.mag").to_owned(),
        expected: "model 'model' is missing a tool feedback route",
    })
    .await;
}

#[tokio::test]
async fn authored_model_requires_an_answer_edge_to_the_staged_inbox() {
    check_authored_model(ModelCase::BuildError {
        source: include_str!("fixtures/model-node/missing-staged-answer.mag").to_owned(),
        expected: "staged tool feedback for model 'model' is missing its Answer edge to inbox 'inbox'; connect model.answer to inbox.answer",
    })
    .await;
}

const MODEL_CALLS: &str = r#"  edge(model, "tool_calls", execute, "calls"),"#;
const MODEL_RETURN: &str = r#"  round_edge(execute, "results", model, "tool_results"),"#;
const STOCK_EXECUTOR: &str = r#"let executor = tools("execute", scope)"#;

#[tokio::test]
async fn authored_model_requires_an_explicit_return_edge() {
    check_authored_model(ModelCase::BuildError {
        source: MODEL_NODE.replace(MODEL_RETURN, ""),
        expected: "model 'model' is missing a tool feedback route",
    })
    .await;
}

#[tokio::test]
async fn authored_model_rejects_crossed_stock_feedback_loops() {
    let source = two_models(false)
        .replace(
            MODEL_RETURN,
            r#"  round_edge(execute, "results", other, "tool_results"),"#,
        )
        .replace(
            r#"round_edge(other_execute, "results", other,"#,
            r#"round_edge(other_execute, "results", model,"#,
        );
    check_authored_model(ModelCase::BuildError {
        source,
        expected: "tools 'execute' returns results to model 'other' but does not receive its calls",
    })
    .await;
}

#[tokio::test]
async fn authored_model_rejects_prompt_on_the_results_side() {
    check_authored_model(ModelCase::BuildError {
        source: MODEL_NODE.replace(
            MODEL_RETURN,
            r#"  round_edge(prompt("A"), "out", model, "tool_results"),"#,
        ),
        expected: "edge A.out -> model.tool_results: incompatible type",
    })
    .await;
}

#[tokio::test]
async fn authored_model_rejects_stock_executor_toolset_mismatches_before_dispatch() {
    for executor_scope in [
        r#"Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: ["other"]}"#,
        r#"Toolset {policy: ToolApprovalPolicy.Default, tools: ["echo"]}"#,
    ] {
        let source = MODEL_NODE.replace(
            STOCK_EXECUTOR,
            &format!(r#"let executor = tools("execute", {executor_scope})"#),
        );
        check_authored_model(ModelCase::BuildError {
            source,
            expected: "model 'model' and tools 'execute' have different toolsets",
        })
        .await;
    }
}

fn two_models(shared: bool) -> String {
    let other_executor = if shared {
        "let other_execute = execute"
    } else {
        r#"let other_executor = tools("other-executor", scope)
let other_execute = subgraph(other_executor, [whole_input("calls", other_executor)], [whole_output("results", other_executor)])"#
    };
    MODEL_NODE
        .replace("let prompt:", &format!(r#"let other = llm<_, String, TextAnswer>("other", pick, AgentConfig<Unit> {{model: nil, system: "Answer briefly.", toolset: scope}}, ModelPorts {{options: false, completed: false, cancelled: false}})
{other_executor}
let prompt:"#))
        .replace(r#"  edge(prompt("B"), "out", model, "prompt"),"#, r#"  edge(prompt("B"), "out", other, "prompt"),"#)
        .replace("  edge(prompt(\"C\"), \"out\", model, \"prompt\"),\n", "")
        .replace(MODEL_RETURN, &format!(r#"{MODEL_RETURN}
  edge(other, "tool_calls", other_execute, "calls"),
  round_edge(other_execute, "results", other, "tool_results"),"#))
        .replace("  edge(model, \"answer\", barrier, \"in\"),", "  edge(model, \"answer\", barrier, \"in\"),\n  edge(other, \"answer\", barrier, \"in\"),")
}

#[tokio::test]
async fn authored_model_rejects_a_shared_executor_endpoint() {
    check_authored_model(ModelCase::BuildError {
        source: two_models(true),
        expected: "model feedback executor endpoint 'execute' is shared by models",
    })
    .await;
}

#[tokio::test]
async fn authored_model_rejects_multiple_stock_executors_before_dispatch() {
    let source = MODEL_NODE
        .replace(
            "let prompt:",
            r#"let other_executor = tools("other-execute", scope)
let other_execute = subgraph(other_executor, [whole_input("calls", other_executor)], [whole_output("results", other_executor)])
let prompt:"#,
        )
        .replace(
            MODEL_RETURN,
            &format!(
                r#"{MODEL_RETURN}
  edge(model, "tool_calls", other_execute, "calls"),
  round_edge(other_execute, "results", model, "tool_results"),"#
            ),
        );
    check_authored_model(ModelCase::BuildError {
        source,
        expected: "model 'model' sends tool_calls to multiple stock executors",
    })
    .await;
}

#[tokio::test]
async fn authored_model_keeps_identical_call_ids_in_separate_feedback_loops() {
    check_authored_model(ModelCase::TwoModels).await;
}

#[tokio::test]
async fn authored_model_finishes_two_tool_rounds_before_starting_queued_prompts() {
    check_authored_model(ModelCase::ToolRounds).await;
}

#[tokio::test]
async fn authored_model_answers_without_a_dummy_executor() {
    check_authored_model(ModelCase::PromptOnly).await;
}

#[tokio::test]
async fn authored_model_fails_visibly_on_unexpected_external_call_in_prompt_only_mode() {
    check_authored_model(ModelCase::UnexpectedExternalTool).await;
}

#[tokio::test]
async fn authored_model_rejects_bad_tool_feedback_before_recording_any_result() {
    let first = json!({"id":"first", "name":"echo", "output":"valid first entry"});
    let second = json!({"id":"second", "name":"echo", "output":"valid second entry"});
    for (batch, expected) in [
        (json!(false), "Expected the tool executor's result batch"),
        (
            json!({"first":first,"second":second}),
            "must be an ordered array",
        ),
        (json!([first, null]), "entry 2 must be an object"),
        (
            json!([first, {"id":"second", "name":"echo", "error":{}}]),
            "entry 2 has a non-string error",
        ),
        (
            json!([first, {"id":"unexpected", "name":"echo"}]),
            "entry 2 does not match the pending call",
        ),
        (
            json!([first, {"id":"second", "name":"unexpected"}]),
            "entry 2 does not match the pending call",
        ),
        (
            json!([second, first]),
            "entry 1 does not match the pending call",
        ),
    ] {
        check_authored_model(ModelCase::BadFeedback(batch, expected)).await;
    }
}

async fn check_isolated_feedback(stdin: &mut ChildStdin, reader: &mut ProcessReader) {
    use std::collections::{BTreeMap, BTreeSet};

    let object = |v: Value| v.as_object().unwrap().clone();
    let mut started = BTreeSet::new();
    let mut continued = BTreeSet::new();
    let mut invocations = BTreeMap::new();
    let mut answers = BTreeSet::new();
    loop {
        let outgoing = read_outgoing(reader, "two-model feedback event").await;
        let body = event_body(&outgoing).unwrap();
        match body_kind(body).unwrap() {
            "conversation.provider.invoke.request" => {
                let actor = body["invocation"]["actor_id"].as_str().unwrap();
                let request = body["request_id"].as_str().unwrap();
                let label = match actor {
                    "model" => "A",
                    "other" => "B",
                    _ => panic!("unexpected model: {body:?}"),
                };
                if started.insert(actor.to_owned()) {
                    send_event(
                        stdin,
                        completion_event(
                            request,
                            "tool_call",
                            object(json!({
                                "id":"shared-call", "name":"echo", "arguments":{"label":label},
                            })),
                        ),
                    )
                    .await;
                    send_event(
                        stdin,
                        completed(request, json!({"finish_reason":"tool_calls"})),
                    )
                    .await;
                } else {
                    assert_eq!(invocations.len(), 2);
                    assert!(
                        continued.insert(actor.to_owned()),
                        "duplicate continuation: {body:?}"
                    );
                    send_event(
                        stdin,
                        completed(request, json!({"text":label,"finish_reason":"stop"})),
                    )
                    .await;
                }
            }
            k if k == format!("{GATE}.tool.invoke") && body["name"] == "echo" => {
                let label = body["args"]["label"].as_str().unwrap();
                assert!(matches!(label, "A" | "B"));
                assert!(invocations
                    .insert(label.to_owned(), body["id"].as_str().unwrap().to_owned())
                    .is_none());
                // Both models must be waiting on the identical call id before
                // either tool finishes. Reply in a fixed order, without sleeps.
                if invocations.len() == 2 {
                    for label in ["B", "A"] {
                        let reply = tool_result(&invocations[label], json!(label));
                        write_env(
                            stdin,
                            Envelope::event(
                                PluginName::new(GATE).unwrap(),
                                Timestamp::now(),
                                reply,
                            ),
                        )
                        .await;
                    }
                }
            }
            "mag.arrival" if body["wire"] == "nefor.agent.Result" => {
                let actor = body["from"].as_str().unwrap();
                let label = match actor {
                    "model" => "A",
                    "other" => "B",
                    _ => panic!("unexpected answer: {body:?}"),
                };
                assert_eq!(
                    body["value"]["value"],
                    json!({"constructor":"Ok", "value":label})
                );
                assert!(answers.insert(actor.to_owned()));
                if answers.len() == 2 {
                    send_event(
                        stdin,
                        object(json!({"kind":"mag.ping", "id":"after-both-answers"})),
                    )
                    .await;
                }
            }
            "mag.pong" if answers.len() == 2 => {
                assert_eq!(continued, answers);
                return;
            }
            "mag.run_result" | "mag.run_failed" => panic!("unexpected run settlement: {body:?}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn authored_split_ports_apply_options_after_the_ordered_round() {
    for staged in [false, true] {
        check_authored_model(ModelCase::SplitPorts {
            staged,
            cancel: false,
        })
        .await;
    }
}

#[tokio::test]
async fn authored_split_ports_discard_the_original_batch_after_model_cancel() {
    for staged in [false, true] {
        check_authored_model(ModelCase::SplitPorts {
            staged,
            cancel: true,
        })
        .await;
    }
}

fn split_ports_program(staged: bool) -> String {
    let mut source = MODEL_NODE
        .replace(
            "ModelPorts {options: false, completed: false, cancelled: false}",
            if staged {
                "ModelPorts {options: true, completed: true, cancelled: false}"
            } else {
                "ModelPorts {options: true, completed: false, cancelled: false}"
            },
        )
        .replace(
            "let pick:",
            concat!(
                include_str!("fixtures/model-node/split-ports.mag"),
                "\nlet pick:"
            ),
        )
        .replace(r#"  edge(prompt("C"), "out", model, "prompt"),"#, "")
        .replace(
            MODEL_CALLS,
            concat!(
                r#"  edge(model, "tool_calls", execute, "calls"),"#,
                "\n",
                r#"  edge(model, "tool_calls", settings_source, "trigger"),
  edge(settings_source, "out", chooser, "selection"),
  edge(chooser, "changed", model, "options"),
  edge(model, "options_applied", chooser, "applied"),"#
            ),
        );
    if staged {
        source = source
            .replace(r#""out", model, "prompt""#, r#""out", inbox, "in""#)
            .replace(
                MODEL_RETURN,
                r#"  edge(execute, "results", inbox, "results"),
  edge_case(inbox, "out", "Start", model, "prompt"),
  edge_case(inbox, "out", "Resume", model, "tool_results"),
  edge_case(inbox, "out", "Followup", model, "followup"),
  edge(model, "tool_calls", note_source, "trigger"),
  edge(note_source, "out", inbox, "nudge"),
  edge(model, "completed", inbox, "completed"),"#,
            );
    }
    source
}

async fn check_split_ports(stdin: &mut ChildStdin, reader: &mut ProcessReader, cancel: bool) {
    let object = |v: Value| v.as_object().unwrap().clone();
    let mut requests = 0;
    let mut invocations = std::collections::BTreeMap::new();
    let mut ack = 0;
    let mut cancel_applied = false;
    let mut cancel_requested = false;
    let mut sent_replies = false;
    loop {
        let event = read_outgoing(reader, "split ports").await;
        let body = event_body(&event).unwrap();
        match body_kind(body).unwrap() {
            "conversation.provider.invoke.request" => {
                requests += 1;
                let request = body["request_id"].as_str().unwrap();
                match requests {
                    1 => {
                        for id in ["first", "second"] {
                            send_event(
                                stdin,
                                completion_event(
                                    request,
                                    "tool_call",
                                    object(json!({"id":id,"name":"echo","arguments":{"slot":id}})),
                                ),
                            )
                            .await;
                        }
                        send_event(
                            stdin,
                            completed(request, json!({"finish_reason":"tool_calls"})),
                        )
                        .await;
                    }
                    2 if !cancel => {
                        assert_eq!(ack, 1);
                        send_event(
                            stdin,
                            completed(request, json!({"text":"A done","finish_reason":"stop"})),
                        )
                        .await;
                    }
                    3 if !cancel => {
                        assert_eq!(ack, 1);
                        return;
                    }
                    _ => panic!("unexpected provider request: {body:?}"),
                }
            }
            "mag.arrival" if body["from"] == "model" && body["wire"] == "nefor.options.Applied" => {
                assert_eq!(body["value"]["value"]["model"], "new-model");
                assert_eq!(requests, 1, "selection must not generate");
                ack += 1;
            }
            k if k == format!("{GATE}.tool.invoke") && body["name"] == "echo" => {
                invocations.insert(
                    body["args"]["slot"].as_str().unwrap().to_owned(),
                    body["id"].as_str().unwrap().to_owned(),
                );
            }
            "mag.applied" if cancel => {
                assert_eq!(body["ok"], true, "{body:?}");
                cancel_applied = true;
            }
            "mag.diagnostic" if body["diagnostic"]["kind"] == "unused_tool_results" => {
                assert!(cancel);
                assert_eq!(requests, 1);
                let diagnostic = &body["diagnostic"];
                assert_eq!(diagnostic["reason"], "feedback_target_dead");
                assert_eq!(diagnostic["slots"][0]["id"], "first");
                assert_eq!(diagnostic["slots"][1]["id"], "second");
                assert_eq!(diagnostic["slots"][1]["status"], "error");
                return;
            }
            "mag.error" | "mag.run_failed" | "mag.run_result" => {
                panic!("unexpected split run result: {body:?}")
            }
            _ => {}
        }
        if invocations.len() == 2 && ack == 1 && !sent_replies {
            if cancel && !cancel_applied {
                if !cancel_requested {
                    cancel_requested = true;
                    send_event(stdin, object(json!({"kind":"mag.apply","id":"stop-model","run_id":"standalone-model","artifact":{"format":"nefor.mag","version":4,"kind":"delta","delta":{"types":{},"actors":[],"routes":[],"messages":[],"nodes":[],"kills":["model"]}}}))).await;
                }
            } else {
                sent_replies = true;
                for id in ["second", "first"] {
                    let mut reply = tool_result(&invocations[id], json!("one"));
                    if id == "second" {
                        reply.remove("output");
                        reply.insert("error".into(), json!("slot two failed"));
                    }
                    write_env(
                        stdin,
                        Envelope::event(PluginName::new(GATE).unwrap(), Timestamp::now(), reply),
                    )
                    .await;
                }
            }
        }
    }
}

async fn check_authored_model(case: ModelCase) {
    let split = match &case {
        ModelCase::SplitPorts { staged, cancel } => Some((*staged, *cancel)),
        _ => None,
    };
    let typed_prompt = matches!(&case, ModelCase::TypedPrompt);
    let two_full_turns = matches!(&case, ModelCase::TwoModels);
    let prompt_only = matches!(
        &case,
        ModelCase::PromptOnly | ModelCase::UnexpectedExternalTool
    );
    let expected_failure = match &case {
        ModelCase::BadFeedback(_, expected) => Some(*expected),
        ModelCase::UnexpectedExternalTool => {
            Some("Prompt-only model requested unexpected external tool: echo")
        }
        _ => None,
    };
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("mag.toml"), "version = 1\n").unwrap();
    let program = match &case {
        ModelCase::BuildError { source, .. } => {
            std::fs::write(project.join("results.json"), "[]").unwrap();
            source.clone()
        }
        ModelCase::BadFeedback(batch, _) => {
            std::fs::write(project.join("results.json"), batch.to_string()).unwrap();
            MODEL_NODE
                .replace(STOCK_EXECUTOR, include_str!("fixtures/model-node/bad-feedback.mag"))
        }
        ModelCase::PromptOnly | ModelCase::UnexpectedExternalTool => MODEL_NODE
            .replace("tools: [\"echo\"]", "tools: []")
            .replace(MODEL_CALLS, "")
            .replace(MODEL_RETURN, ""),
        ModelCase::TypedPrompt => include_str!("fixtures/model-node/typed-prompt.mag").to_owned(),
        ModelCase::ToolRounds => MODEL_NODE
            // Repeating the same authored edges must not dispatch either leg twice.
            .replace(MODEL_CALLS, &format!("{MODEL_CALLS}\n{MODEL_CALLS}"))
            .replace(MODEL_RETURN, &format!("{MODEL_RETURN}\n{MODEL_RETURN}"))
            .replace("identity<Result<AgentError, TextAnswer>>", "identity<ProviderInput>")
            .replace("let pick:", concat!(include_str!("fixtures/model-node/project-answer.mag"), "\nlet pick:"))
            .replace("  edge(model, \"answer\", barrier, \"in\"),", "  edge(model, \"answer\", project_answer, \"in\"),\n  edge(project_answer, \"out\", barrier, \"in\"),"),
        ModelCase::TwoModels => two_models(false),
        ModelCase::SplitPorts { staged, .. } => split_ports_program(*staged),
    };
    std::fs::write(project.join("main.mag"), program).unwrap();
    let sessions_root = temp.path().join("sessions");
    let mut child = spawn_mag(temp.path(), Some(&sessions_root)).await;
    let output_dir = sessions_root
        .join(SESSION_ID)
        .join("mag/runs/standalone-model");
    let structured = json!({"nested":[true,null,{"text":"reply-1"}]});
    let image = json!({"type":"media","media_type":"image/png","data":"AA=="});
    let provider_image = image.clone();
    let provider_structured = structured.clone();
    let mut native_round = 0;
    let mut native_users = std::collections::BTreeSet::new();
    let (mut stdin, mut reader) = regression_conversation_process::attach_with_backend(
        &mut child,
        PROVIDER,
        None,
        move |request| {
            let messages = request["messages"].as_array().unwrap();
            if typed_prompt {
                let typed: Vec<_> = messages
                    .iter()
                    .filter(|msg| msg["role"] == "user")
                    .map(|msg| &msg["content"])
                    .collect();
                assert_eq!(typed.len(), 1, "{messages:?}");
                let root = &typed[0]["mag_type"]["root"];
                assert_eq!(root["kind"], "product");
                assert_eq!(root["components"][0]["name"], "main.Task");
                assert_eq!(root["components"][1]["name"], "main.Context");
                assert_eq!(
                    typed[0]["value"],
                    json!([{ "instruction": "Review" }, { "priority": 7 }])
                );
                return;
            }
            let users: Vec<_> = messages
                .iter()
                .filter(|msg| msg["role"] == "user")
                .map(|msg| msg["content"].as_str().unwrap())
                .collect();
            let tools: Vec<_> = messages
                .iter()
                .filter(|msg| msg["role"] == "tool")
                .map(|msg| (msg["tool_call_id"].as_str().unwrap(), &msg["content"]))
                .collect();
            if let Some((staged, _)) = split {
                let transcript: Vec<_> = messages
                    .iter()
                    .filter_map(|m| match m["role"].as_str() {
                        Some("user") => m["content"].as_str(),
                        Some("tool") => m["tool_call_id"].as_str(),
                        _ => None,
                    })
                    .collect();
                let mut expected = vec!["A"];
                if native_round > 0 {
                    expected.extend(["first", "second"]);
                    if staged {
                        expected.push("N");
                    }
                }
                if native_round == 2 {
                    expected.push("B");
                }
                assert_eq!(transcript, expected);
                assert_eq!(
                    request["model"],
                    if native_round == 2 {
                        "new-model"
                    } else {
                        "opus"
                    }
                );
                if native_round == 2 {
                    assert_eq!(request["reasoning_effort"], "high");
                }
                native_round += 1;
                return;
            }
            if two_full_turns {
                assert_eq!(users.len(), 1);
                assert!(matches!(users[0], "A" | "B"));
                if native_users.insert(users[0].to_owned()) {
                    assert!(tools.is_empty());
                } else {
                    assert_eq!(tools, [("shared-call", &json!(users[0]))]);
                }
                return;
            }
            let expected_users: &[&str] = match (prompt_only, native_round) {
                (_, 0) | (false, 1..=2) => &["A"],
                (true, 1) | (false, 3) => &["A", "B"],
                (true, 2) | (false, 4) => &["A", "B", "C"],
                _ => panic!("unexpected provider request: {request:?}"),
            };
            let expected_ids: &[&str] = match native_round {
                _ if prompt_only || native_round == 0 => &[],
                1 => &["first", "second"],
                _ => &["first", "second", "third"],
            };
            assert_eq!(users, expected_users, "provider round {native_round}");
            assert_eq!(
                tools.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                expected_ids
            );
            if !prompt_only && native_round > 0 {
                let text = tools[0]
                    .1
                    .as_str()
                    .expect("structured result is projected as text");
                assert_eq!(
                    serde_json::from_str::<Value>(text).unwrap(),
                    provider_structured
                );
                assert_eq!(*tools[1].1, provider_image);
            }
            if !prompt_only && native_round > 1 {
                assert_eq!(*tools[2].1, "[tool error] tool failed");
            }
            native_round += 1;
        },
    );
    assert!(matches!(
        read_outgoing(&mut reader, "ready").await.body,
        Body::System(SystemBody::Ready { .. })
    ));
    write_env(
        &mut stdin,
        Envelope::system(
            PluginName::engine(),
            Timestamp::now(),
            SystemBody::ReadyOk {
                engine_version: "test".into(),
            },
        ),
    )
    .await;
    let object = |v: Value| v.as_object().unwrap().clone();
    send_event(&mut stdin, object(json!({
        "kind":"mag.build", "id":"build-model", "project_root":project, "cache_dir":temp.path().join("cache"),
        "entry":"main.mag", "module_roots":[PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib"), PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/nefor-agent/mag/lib")],
    }))).await;
    let artifact = loop {
        let outgoing = read_outgoing(&mut reader, "compiled model").await;
        let body = event_body(&outgoing).unwrap();
        if body_kind(body) == Some("mag.hello") {
            continue;
        }
        if let ModelCase::BuildError { expected, .. } = &case {
            assert_eq!(body_kind(body), Some("mag.error"), "{body:?}");
            assert!(body.get("artifact").is_none());
            let error = format!("{body:?}");
            assert!(error.contains(expected), "{error}");
            return;
        }
        assert_eq!(body_kind(body), Some("mag.loaded"), "{body:?}");
        break body["artifact"].clone();
    };
    if matches!(&case, ModelCase::ToolRounds) {
        let actors = artifact["program"]["initial"]["actors"].as_array().unwrap();
        for (id, factory) in [
            ("model", "nefor.factory.model-turn"),
            ("execute", "nefor.factory.run-tool"),
        ] {
            let actor = actors.iter().find(|actor| actor["id"] == id).unwrap();
            assert_eq!(actor["factory"], factory);
            let params = &actor["params"]["value"];
            assert_eq!(params["tools"], json!(["echo"]), "{id}");
            assert_eq!(
                params["tool_approval_policy"]["constructor"], "ReadOnly",
                "{id}"
            );
        }
    }
    send_event(&mut stdin, object(json!({
        "kind":"mag.execute", "id":"exec-model", "session_id":SESSION_ID, "run_id":"standalone-model", "artifact":artifact,
    }))).await;

    if typed_prompt {
        check_typed_prompt(&mut stdin, &mut reader).await;
        return;
    }
    if let Some((_, cancel)) = split {
        check_split_ports(&mut stdin, &mut reader, cancel).await;
        return;
    }
    if two_full_turns {
        check_isolated_feedback(&mut stdin, &mut reader).await;
        return;
    }

    let mut requests = 0;
    let mut accepted_prompts = 0;
    let mut recorded = Vec::new();
    let mut users = std::collections::BTreeSet::new();
    let mut replies = std::collections::BTreeMap::new();
    let mut answers = Vec::new();
    let mut turn_failed = 0;
    let mut raw_batches = 0;
    let mut published_outputs = Vec::new();
    let mut projected_answers = 0;
    let project_answer = matches!(case, ModelCase::ToolRounds);
    let answer_text = |label: &str| {
        if project_answer {
            label.repeat(6000)
        } else {
            label.to_owned()
        }
    };
    loop {
        let outgoing = read_outgoing(&mut reader, "standalone model event").await;
        let body = event_body(&outgoing).unwrap();
        if body_kind(body) == Some("mag.arrival")
            && expected_failure.is_none()
            && matches!(body["from"].as_str(), Some("model" | "execute"))
        {
            let source = body["from"].as_str().unwrap();
            let path = PathBuf::from(
                body["value"]["output_path"]
                    .as_str()
                    .expect("published output path"),
            );
            let bytes = std::fs::read(&path).unwrap();
            let stored: Value = serde_json::from_slice(&bytes).unwrap();
            if source == "execute" {
                assert_eq!(stored["kind"], "generic-tool.ToolHandle");
                let results = &stored["value"]["results"];
                if raw_batches == 0 {
                    assert_eq!(results[0]["output"], structured);
                    assert_eq!(results[1]["output"], image);
                } else {
                    assert_eq!(results[0]["error"], "tool failed");
                }
                assert_eq!(stored["arrival_id"], body["arrival_id"]);
            } else {
                assert_eq!(stored["value"], body["value"]["value"]);
            }
            published_outputs.push((
                source.to_owned(),
                path,
                bytes,
                body["arrival_id"].as_str().unwrap().to_owned(),
            ));
        }
        match body_kind(body).unwrap() {
            "mag.firing" if body["id"] == "model" && requests < 2 => accepted_prompts += 1,
            "conversation.fact.append"
                if body["fact"]["kind"] == "message_started" && body["fact"]["role"] == "user" =>
            {
                assert_eq!(
                    answers.len(),
                    recorded.len(),
                    "started a user message before the prior answer"
                );
                users.insert(body["fact"]["message_id"].as_str().unwrap().to_owned());
            }
            "conversation.fact.append"
                if body["fact"]["kind"] == "content_chunk_appended"
                    && body["fact"]["message_id"]
                        .as_str()
                        .is_some_and(|id| users.contains(id)) =>
            {
                let user = body["fact"]["chunk"]["data"].as_str().unwrap();
                assert_eq!(
                    answers.len(),
                    recorded.len(),
                    "prompt {user} recorded before prior answer"
                );
                recorded.push(user.to_owned());
            }
            "conversation.fact.append" if expected_failure.is_some() => {
                let fact = &body["fact"];
                match fact["kind"].as_str().unwrap() {
                    "tool_result_recorded" | "tool_error_recorded" => {
                        panic!("recorded part of an invalid batch: {fact:?}");
                    }
                    "turn_failed" => {
                        let expected = expected_failure.unwrap();
                        assert!(
                            fact["detail"]["error"].as_str().unwrap().contains(expected),
                            "{fact:?}"
                        );
                        turn_failed += 1;
                    }
                    _ => {}
                }
            }
            "conversation.provider.invoke.request" => {
                assert!(
                    expected_failure.is_none() || requests == 0,
                    "continued after invalid feedback"
                );
                assert_eq!(body["invocation"]["actor_id"], "model");
                let request = body["request_id"].as_str().unwrap();
                requests += 1;
                if requests == 1 || (!prompt_only && requests <= 3) {
                    assert_eq!(recorded, ["A"]);
                    assert!(answers.is_empty());
                }
                let calls: &[(&str, u64)] = match (&case, requests) {
                    (ModelCase::UnexpectedExternalTool, 1) => &[("first", 1)],
                    (_, 1) if !prompt_only => &[("first", 1), ("second", 2)],
                    (_, 2) if !prompt_only => &[("third", 3)],
                    _ => &[],
                };
                for (id, slot) in calls {
                    send_event(
                        &mut stdin,
                        completion_event(
                            request,
                            "tool_call",
                            object(json!({
                                "id":id, "name":"echo", "arguments":{"slot":slot},
                            })),
                        ),
                    )
                    .await;
                }
                let reply = match (prompt_only, requests) {
                    (_, _) if !calls.is_empty() => {
                        completed(request, json!({"finish_reason":"tool_calls"}))
                    }
                    (true, 1) | (false, 3) => completed(
                        request,
                        json!({"text":answer_text("A done"),"finish_reason":"stop"}),
                    ),
                    (true, 2) | (false, 4) => {
                        completion_event(request, "failed", object(json!({"error":"B failed"})))
                    }
                    (true, 3) | (false, 5) => completed(
                        request,
                        json!({"text":answer_text("C done"),"finish_reason":"stop"}),
                    ),
                    _ => panic!("extra provider request: {body:?}"),
                };
                send_event(&mut stdin, reply).await;
            }
            k if k == format!("{GATE}.tool.invoke") && body["name"] == "echo" => {
                assert!(
                    !prompt_only,
                    "prompt-only model must not dispatch an external tool"
                );
                assert!(answers.is_empty());
                assert_eq!(recorded, ["A"]);
                assert_eq!(body["name"], "echo");
                assert_eq!(body["allowlist"], json!(["echo"]));
                assert_eq!(body["approval_policy"], "ReadOnly");
                let slot = body["args"]["slot"].as_u64().unwrap();
                assert_eq!(requests, if slot == 3 { 2 } else { 1 });
                assert!(replies
                    .insert(slot, body["id"].as_str().unwrap().to_owned())
                    .is_none());
                let ready: &[u64] = match (requests, replies.len()) {
                    (1, 2) => {
                        assert_eq!(accepted_prompts, 3, "B and C arrived before any results");
                        &[2, 1]
                    }
                    (2, 3) => &[3],
                    _ => &[],
                };
                for slot in ready {
                    let mut reply = match slot {
                        1 => tool_result(&replies[slot], structured.clone()),
                        2 => tool_result(&replies[slot], image.clone()),
                        3 => object(
                            json!({"kind":"tool.result", "id":replies[slot], "error":"tool failed"}),
                        ),
                        _ => unreachable!(),
                    };
                    reply.insert("completion_delivery".into(), json!("async"));
                    write_env(
                        &mut stdin,
                        Envelope::event(PluginName::new(GATE).unwrap(), Timestamp::now(), reply),
                    )
                    .await;
                }
            }
            "mag.arrival" if body["from"] == "execute" && expected_failure.is_none() => {
                assert_eq!(body["wire"], "generic-tool.ToolHandle", "{body:?}");
                let expected = match raw_batches {
                    0 => json!([
                        {"id":"first", "name":"echo", "status":"ok"},
                        {"id":"second", "name":"echo", "status":"ok"},
                    ]),
                    1 => json!([
                        {"id":"third", "name":"echo", "status":"error"},
                    ]),
                    _ => panic!("extra raw batch: {body:?}"),
                };
                assert_eq!(body["value"]["value"], json!({"results":expected}));
                assert_eq!(body["value"]["kind"], "tool_result_status");
                raw_batches += 1;
            }
            "mag.arrival" if body["from"] == "model" && body["wire"] == "nefor.agent.Result" => {
                let answer = &body["value"]["value"];
                match answers.len() {
                    0 => assert_eq!(
                        *answer,
                        json!({"constructor":"Ok", "value":answer_text("A done")})
                    ),
                    1 => {
                        assert_eq!(answer["constructor"], "Error");
                        assert_eq!(answer["value"]["reason"]["value"]["message"], "B failed");
                    }
                    2 => assert_eq!(
                        *answer,
                        json!({"constructor":"Ok", "value":answer_text("C done")})
                    ),
                    _ => panic!("extra answer: {body:?}"),
                }
                answers.push(answer.clone());
                if answers.len() == 3 {
                    send_event(
                        &mut stdin,
                        object(json!({"kind":"mag.ping", "id":"after-C"})),
                    )
                    .await;
                }
            }
            "mag.arrival" if body["from"] == "project-answer" => {
                let answer = answers.last().expect("source publication precedes routing");
                if answer["constructor"] == "Ok" {
                    let (_, path, ..) = published_outputs.last().unwrap();
                    let projected = body["value"]["messages"][0]["content"].as_str().unwrap();
                    assert!(projected.contains(&format!("Full output: {}", path.display())));
                    projected_answers += 1;
                }
            }
            "mag.pong" if answers.len() == 3 => break,
            "mag.run_failed" if expected_failure.is_some() => {
                let expected = expected_failure.unwrap();
                assert!(format!("{body:?}").contains(expected), "{body:?}");
                assert_eq!(turn_failed, 1);
                assert_eq!(requests, 1);
                assert_eq!(recorded, ["A"]);
                return;
            }
            "mag.run_result" | "mag.run_failed" => panic!("unexpected run settlement: {body:?}"),
            _ => {}
        }
    }
    assert_eq!(requests, if prompt_only { 3 } else { 5 });
    assert_eq!(raw_batches, if prompt_only { 0 } else { 2 });
    assert_eq!(recorded, ["A", "B", "C"]);
    assert_eq!(
        published_outputs
            .iter()
            .filter(|(source, ..)| source == "model")
            .count(),
        if prompt_only { 3 } else { 5 }
    );
    assert_eq!(
        published_outputs
            .iter()
            .filter(|(source, ..)| source == "execute")
            .count(),
        raw_batches
    );
    assert_eq!(projected_answers, if project_answer { 2 } else { 0 });
    // Reopen the original publications after all later model and tool outputs.
    for (source, path, original, arrival_id) in published_outputs {
        assert!(
            std::fs::read(&path).unwrap() == original,
            "{source} overwrote {path:?}"
        );
        let sequence = arrival_id.strip_prefix("arrival:").unwrap();
        assert_eq!(path, output_dir.join(format!("@arrival-{sequence}.output")));
    }
}

#[tokio::test]
async fn authored_typed_prompt_projects_an_assembled_value_to_the_model() {
    check_authored_model(ModelCase::TypedPrompt).await;
}

async fn check_typed_prompt(stdin: &mut ChildStdin, reader: &mut ProcessReader) {
    let mut requests = 0;
    loop {
        let event = read_outgoing(reader, "typed model turn").await;
        let body = event_body(&event).unwrap();
        match body_kind(body) {
            Some("conversation.provider.invoke.request") => {
                requests += 1;
                assert_eq!(requests, 1);
                send_event(
                    stdin,
                    completed(
                        body["request_id"].as_str().unwrap(),
                        json!({"text": "reviewed", "finish_reason": "stop"}),
                    ),
                )
                .await;
            }
            Some("mag.arrival") if body["from"] == "model" => {
                assert_eq!(requests, 1);
                assert_eq!(
                    body["value"]["value"],
                    json!({"constructor":"Ok", "value":"reviewed"})
                );
                return;
            }
            Some("mag.error" | "mag.run_failed" | "mag.run_result") => {
                panic!("unexpected typed prompt outcome: {body:?}")
            }
            _ => {}
        }
    }
}
