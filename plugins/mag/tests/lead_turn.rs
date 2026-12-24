//! Process coverage for hosted lead turns, typed model output and dynamic agents.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use mag::json::concrete_type_from_json;
use serde_json::{json, Map, Value};
use tokio::io::DuplexStream as ChildStdin;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Child;

#[path = "support/canonical_conversation.rs"]
mod canonical_conversation;
#[path = "support/canonical_conversation_service.rs"]
mod canonical_conversation_service;
fn gate_specs(lua: &mlua::Lua) -> Vec<Value> {
    use mlua::LuaSerdeExt;
    let specs = lua
        .load(
            r#"
        local example, gate = ...
        package.path = example .. '/?.lua;' .. example .. '/?/init.lua;' .. package.path
        -- Only advertisements cross this peer; the process test answers invocations.
        local function unused() error('unexpected execution while collecting tool specs') end
        local files = require('libs.basic-tools').tools {
          max_read_bytes = 32768, decide_write = 'safe', invoke = unused,
        }
        local discovery = assert(require('libs.read-only-tools').build { gate = gate, instruction_cwd = example,
          include = { 'discover_instruction_files' } })
        local own = { name = 'own-tools', tools = require('tools')({ skills_folders = {} }, 32768) }
        local workflow, err = require('libs.lead-workflow').new {
          tool_gate = gate, sessions_root = example, current_session_id = unused,
          resolve_model_snapshot = unused, decide_capability = unused,
          agentic_loop = {
            capability_lost = unused, acquire_request_obligation = unused,
            settle_request_obligation = unused, record_request_outcome = unused,
            relay_run_completion = unused, fail_request = unused, interrupt_request = unused,
            current_request_ids = unused, mag_authority_lost = unused,
          },
        }
        assert(workflow, err and err.message)
        local sources = { {name = 'basic-tools', tools = files}, discovery.source, own, workflow.source }
        local specs = nefor.json.mark_array({})
        for _, source in ipairs(sources) do
          for _, definition in ipairs(source.tools) do
            if not definition.workflow_only then
              local spec = definition.spec()
              spec.owner, spec.context = source.name, nil
              spec.execution = spec.execution or { kind = 'routed' }
              specs[#specs + 1] = spec
            end
          end
        end
        return specs
        "#,
        )
        .call::<mlua::Value>((example_dir().display().to_string(), GATE))
        .unwrap();
    lua.from_value(specs).unwrap()
}

#[path = "support/regression_conversation_process.rs"]
mod regression_conversation_process;
#[path = "support/stock_turn.rs"]
mod stock_turn;
use regression_conversation_process::ProcessStream;

/// The process stream plus the conversation facts seen on it, retained
/// across interleaved actor requests until a provider round consumes them.
struct ProcessReader {
    stream: ProcessStream,
    facts: Vec<Value>,
    firings: Vec<Map<String, Value>>,
}

#[derive(Debug)]
struct ProviderRequest {
    body: Map<String, Value>,
    run_id: String,
    actor_id: String,
}

impl std::ops::Deref for ProviderRequest {
    type Target = Map<String, Value>;
    fn deref(&self) -> &Self::Target {
        &self.body
    }
}

impl std::ops::Deref for ProcessReader {
    type Target = ProcessStream;
    fn deref(&self) -> &Self::Target {
        &self.stream
    }
}
impl std::ops::DerefMut for ProcessReader {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.stream
    }
}
impl ProcessReader {
    fn new((stdin, stream): (ChildStdin, ProcessStream)) -> (ChildStdin, Self) {
        let reader = Self {
            stream,
            facts: Vec::new(),
            firings: Vec::new(),
        };
        (stdin, reader)
    }

    // The thin request names the conversation. Its input facts carry the
    // run and node that produced them, even when other actors interleave.
    fn provider_round(&mut self, body: Map<String, Value>) -> (ProviderRequest, Vec<Value>) {
        let input = self
            .facts
            .iter()
            .rev()
            .find(|fact| {
                fact["conversation_id"] == body["conversation_id"]
                    && fact["kind"] == "message_completed"
            })
            .expect("provider round has a completed input message");
        let fire = self
            .firings
            .iter()
            .rev()
            .find(|fire| fire["run_id"] == input["run_id"] && fire["id"] == input["actor_id"])
            .expect("provider input belongs to a model firing");
        let request = ProviderRequest {
            body,
            run_id: fire["run_id"].as_str().unwrap().to_owned(),
            actor_id: fire["id"].as_str().unwrap().to_owned(),
        };
        let (selected, pending) =
            std::mem::take(&mut self.facts)
                .into_iter()
                .partition(|fact: &Value| {
                    fact["conversation_id"] == request["conversation_id"]
                        && fact["run_id"] == request.run_id
                });
        self.facts = pending;
        (request, selected)
    }
}
use tokio::time::timeout;

const GATE: &str = "tool-gate";
const SESSION_ID: &str = "lead-turn-session";
const CONVERSATION_ID: &str = "lead-conversation";
const READ_TIMEOUT: Duration = Duration::from_secs(120);

fn binary_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mag-plugin"))
}

fn example_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/nefor-agent")
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lead-turn")
}

fn module_roots() -> [PathBuf; 3] {
    [
        crate::mag_checkout::root().join("lib"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib"),
        example_dir().join("mag/lib"),
    ]
}

fn kernel_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lua/mag-kernel/work-host.lua")
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).expect("create copied module directory");
    for entry in std::fs::read_dir(from).expect("read module directory") {
        let entry = entry.expect("read module entry");
        let destination = to.join(entry.file_name());
        if entry.file_type().expect("read module entry type").is_dir() {
            copy_tree(&entry.path(), &destination);
        } else {
            std::fs::copy(entry.path(), destination).expect("copy module file");
        }
    }
}

fn assert_typed_result(result: &Map<String, Value>) {
    let terminal = result.get("result").expect("terminal result");
    let descriptor = terminal
        .get("semantic_type")
        .expect("terminal result carries semantic type descriptor");
    let semantic_type = concrete_type_from_json(descriptor).expect("valid terminal descriptor");
    assert_eq!(descriptor["name"], "core.types.Result", "{result:?}");
    assert_eq!(
        descriptor["arguments"][0]["name"], "nefor.contracts.AgentError",
        "{result:?}"
    );
    assert_eq!(
        terminal["semantic_type_id"],
        semantic_type.stable_id().as_str(),
        "{result:?}"
    );
    let selected = terminal["value"]["constructor"]
        .as_str()
        .expect("terminal result selects a constructor");
    assert_eq!(
        terminal["constructor_id"],
        semantic_type
            .constructor_id(selected)
            .expect("selected constructor belongs to Result")
            .as_str(),
        "{result:?}"
    );
    assert!(terminal.get("variant").is_none(), "{result:?}");
}

async fn spawn_mag(data_dir: &std::path::Path) -> Child {
    let mut cmd = tokio::process::Command::new(binary_path());
    cmd.arg("--nodes")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/nefor-agent/nodes/declarations.json"
        ))
        .arg("--kernel")
        .arg(kernel_path())
        .arg("--tool-gate")
        .arg(GATE)
        .env("NEFOR_DATA_DIR", data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().expect("spawn mag-plugin");
    let stderr = child.stderr.take().expect("stderr");
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            eprintln!("[mag stderr] {line}");
        }
    });
    child
}

/// Read one MAG output line: a message body, or the first `{"ready":true}`.
async fn read_outgoing(reader: &mut ProcessReader, expecting: &str) -> Map<String, Value> {
    let mut line = String::new();
    match timeout(READ_TIMEOUT, reader.read_line(&mut line)).await {
        Ok(Ok(0)) => panic!("mag stdout closed while expecting {expecting}"),
        Ok(Ok(_)) => {
            let body: Map<String, Value> =
                serde_json::from_str(line.trim_end()).expect("parse output line");
            if body.get("kind").and_then(Value::as_str) == Some("conversation.fact.append") {
                reader.facts.push(body["fact"].clone());
            } else if body.get("kind").and_then(Value::as_str) == Some("mag.firing") {
                reader.firings.push(body.clone());
            }
            body
        }
        Ok(Err(e)) => panic!("read mag stdout while expecting {expecting}: {e}"),
        Err(_) => panic!("timed out waiting for mag output while expecting {expecting}"),
    }
}

async fn next_event(reader: &mut ProcessReader, expecting: &str) -> Map<String, Value> {
    read_outgoing(reader, expecting).await
}

/// Read events until one of kind `kind` arrives; returns it. Other events
/// (lifecycle noise) are skipped.
async fn next_event_of_kind(reader: &mut ProcessReader, kind: &str) -> Map<String, Value> {
    loop {
        let body = next_event(reader, kind).await;
        if body.get("kind").and_then(Value::as_str) == Some(kind) {
            return body;
        }
        if matches!(
            body.get("kind").and_then(Value::as_str),
            Some("mag.error" | "mag.run_failed")
        ) {
            panic!("MAG failure while expecting {kind}: {body:?}");
        }
    }
}

/// Write one input line: `{"from": <sender>, "body": <message>}`.
async fn send_from(stdin: &mut ChildStdin, from: &str, body: Map<String, Value>) {
    let mut line = json!({"from": from, "body": body}).to_string();
    line.push('\n');
    stdin.write_all(line.as_bytes()).await.expect("write line");
    stdin.flush().await.expect("flush line");
}

fn model_snapshot(provider: &str, model: &str) -> Value {
    let selected = json!({"provider": provider, "model": model, "reasoning_effort": "high", "compaction_policy": {"kind": "Disabled"}});
    let mut snapshot = selected.clone();
    snapshot["profiles"] = json!({"current": selected});
    snapshot
}

async fn send_event(stdin: &mut ChildStdin, mut body: Map<String, Value>) {
    let kind = body.get("kind").and_then(Value::as_str).map(str::to_owned);
    let kind = kind.as_deref();
    let source = if kind == Some("mag.execute") {
        body.entry("model_snapshot")
            .or_insert_with(|| model_snapshot("mock-provider", "mock-model"));
        "agentic-loop"
    } else if kind == Some("conversation.provider.event") {
        "conversation-manager"
    } else {
        "engine"
    };
    send_from(stdin, source, body).await;
}

/// MAG's first line is `{"ready":true}`; nothing is sent back.
async fn expect_ready(reader: &mut ProcessReader) {
    assert_eq!(
        Value::Object(read_outgoing(reader, "ready").await),
        json!({"ready": true})
    );
}

async fn shutdown(stdin: ChildStdin, mut child: Child) {
    drop(stdin);
    let _ = timeout(Duration::from_secs(10), child.wait()).await;
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().expect("object").clone()
}

fn assert_thin_provider_request(request: &Map<String, Value>, provider: &str) {
    assert_eq!(
        request.get("kind").and_then(Value::as_str),
        Some("conversation.provider.invoke.request")
    );
    assert_eq!(
        request.get("provider").and_then(Value::as_str),
        Some(provider)
    );
    for forbidden in ["messages", "system"] {
        assert!(
            request.get(forbidden).is_none(),
            "thin provider request must not carry {forbidden}: {request:?}"
        );
    }
}

async fn next_provider_request_with_facts(
    reader: &mut ProcessReader,
    provider: &str,
) -> (ProviderRequest, Vec<Value>) {
    loop {
        let body = next_event(reader, "conversation.provider.invoke.request").await;
        match body.get("kind").and_then(Value::as_str) {
            Some("conversation.fact.append") => {
                // read_outgoing retains facts across interleaved actor requests.
            }
            Some("conversation.provider.invoke.request") => {
                assert_thin_provider_request(&body, provider);
                return reader.provider_round(body);
            }
            Some("mag.error" | "mag.run_failed") => {
                panic!("MAG failure while expecting provider request: {body:?}");
            }
            Some("mag.run_result")
                if body.get("status").and_then(Value::as_str) != Some("completed") =>
            {
                panic!("MAG run settled while expecting provider request: {body:?}");
            }
            _ => {}
        }
    }
}

async fn next_provider_request(reader: &mut ProcessReader, provider: &str) -> ProviderRequest {
    next_provider_request_with_facts(reader, provider).await.0
}

fn facts_json(facts: &[Value]) -> String {
    serde_json::to_string(facts).expect("serialize canonical facts")
}

fn program_initial(artifact: &Value) -> &Value {
    artifact
        .pointer("/program/initial")
        .expect("nefor.mag v3 program.initial")
}

fn completed(provider: &str, request_id: &str, fields: Value) -> Map<String, Value> {
    let mut body = fields.as_object().expect("completion fields").clone();
    body.insert(
        "kind".into(),
        Value::String("conversation.provider.event".into()),
    );
    body.insert("provider".into(), Value::String(provider.to_owned()));
    body.insert("request_id".into(), Value::String(request_id.to_owned()));
    body.insert("event".into(), Value::String("completed".into()));
    body
}

async fn load_typed_task_program(reader: &mut ProcessReader, stdin: &mut ChildStdin) -> Value {
    send_event(
        stdin,
        obj(json!({
            "kind": "mag.load",
            "id": "typed-task-load",
            "source_dir": fixture_dir().to_string_lossy(),
            "module_roots": module_roots(),
            "entry": "typed-task.mag",
        })),
    )
    .await;
    let loaded = next_event_of_kind(reader, "mag.loaded").await;
    loaded
        .get("artifact")
        .cloned()
        .expect("typed task artifact")
}

#[tokio::test]
async fn typed_task_contract_lowers_and_corrects_mock_provider_json() {
    const MOCK: &str = "mock-provider";
    let data_dir = std::env::temp_dir().join(format!("mag-typed-task-{}", std::process::id()));
    std::fs::remove_dir_all(&data_dir).ok();
    std::fs::create_dir_all(&data_dir).expect("mkdir data dir");
    let mut child = spawn_mag(&data_dir).await;
    let (mut stdin, mut reader) = ProcessReader::new(regression_conversation_process::attach(
        &mut child,
        "libs.compositors.openai-translator",
        Some(CONVERSATION_ID),
    ));
    expect_ready(&mut reader).await;

    let artifact = load_typed_task_program(&mut reader, &mut stdin).await;
    let actors = program_initial(&artifact)
        .pointer("/actors")
        .and_then(Value::as_array)
        .unwrap();
    let structured = actors
        .iter()
        .find(|actor| actor.get("id").and_then(Value::as_str) == Some("typed-task.llm"))
        .expect("structured actor lowered");
    assert_eq!(
        structured.get("factory").and_then(Value::as_str),
        Some("nefor.factory.structured-prompt")
    );
    assert_eq!(
        structured.pointer("/params/value/schema/version"),
        Some(&json!(2))
    );
    assert!(
        structured.get("routes").is_none(),
        "artifact-v4 actors do not own routes"
    );

    send_event(
        &mut stdin,
        obj(json!({
            "kind": "mag.execute",
            "id": "typed-schema-tamper",
            "run_id": "typed-schema-tamper-run",
            "session_id": SESSION_ID,
            "principal": "lead",
            "conversation_id": CONVERSATION_ID,
            "artifact": artifact.clone(),
            "params_overlay": {
                "actor:14:typed-task.llm": {
                    "schema": {"version": 1, "root": {"kind": "data"}}
                }
            }
        })),
    )
    .await;
    let rejected = next_event_of_kind(&mut reader, "mag.error").await;
    assert_eq!(
        rejected.get("in_reply_to").and_then(Value::as_str),
        Some("typed-schema-tamper")
    );
    assert!(rejected
        .get("message")
        .and_then(Value::as_str)
        .is_some_and(|message| message.contains("protected compiler-derived param \"schema\"")));

    send_event(
        &mut stdin,
        obj(json!({
            "kind": "mag.execute",
            "id": "typed-exec",
            "run_id": "typed-run",
            "run_name": "typed-task",
            "session_id": SESSION_ID,
            "principal": "lead",
            "conversation_id": CONVERSATION_ID,
            "artifact": artifact,
            "params_overlay": {
                "actor:14:typed-task.llm": { "provider": MOCK, "model": "mock-model" }
            }
        })),
    )
    .await;

    let create = next_provider_request(&mut reader, MOCK).await;
    let first_chat = create["request_id"].as_str().unwrap().to_owned();
    assert_output_tools(&create);
    send_event(
        &mut stdin,
        completed(MOCK, &first_chat, output_write("```json\n{}\n```", true)),
    )
    .await;

    let (create2, correction_facts) = next_provider_request_with_facts(&mut reader, MOCK).await;
    let second_chat = create2
        .get("request_id")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    let correction_history = facts_json(&correction_facts);
    assert!(
        correction_history.contains("malformed_json")
            || correction_history.contains("invalid_json"),
        "correction diagnostics are retained as canonical facts: {correction_facts:?}"
    );
    complete_chat(
        &mut reader,
        &mut stdin,
        &second_chat,
        "{\"task\":\"build\",\"description\":\"Implement it\",\"dependent_tasks\":[]}",
    )
    .await;
    let result = next_event_of_kind(&mut reader, "mag.run_result").await;
    assert_eq!(
        result.get("status").and_then(Value::as_str),
        Some("completed")
    );
    assert_typed_result(&result);
    assert_eq!(
        result.pointer_str("/result/value/value/task"),
        Some("build")
    );
    shutdown(stdin, child).await;
}

#[tokio::test]
async fn whole_agent_error_union_can_drive_a_recovery_agent() {
    const MOCK: &str = "mock-provider";
    let data_dir = std::env::temp_dir().join(format!("mag-recovery-chain-{}", std::process::id()));
    std::fs::remove_dir_all(&data_dir).ok();
    std::fs::create_dir_all(&data_dir).expect("mkdir data dir");
    let mut child = spawn_mag(&data_dir).await;
    let (mut stdin, mut reader) = ProcessReader::new(regression_conversation_process::attach(
        &mut child,
        "libs.compositors.openai-translator",
        Some(CONVERSATION_ID),
    ));
    expect_ready(&mut reader).await;

    send_event(
        &mut stdin,
        obj(json!({
            "kind": "mag.load",
            "id": "recovery-chain-load",
            "source_dir": fixture_dir().to_string_lossy(),
            "module_roots": module_roots(),
            "entry": "recovery-chain.mag",
        })),
    )
    .await;
    let loaded = next_event_of_kind(&mut reader, "mag.loaded").await;
    let artifact = loaded.get("artifact").cloned().expect("recovery artifact");
    send_event(
        &mut stdin,
        obj(json!({
            "kind": "mag.execute",
            "id": "recovery-chain-exec",
            "run_id": "recovery-chain-run",
            "session_id": SESSION_ID,
            "principal": "lead",
            "conversation_id": CONVERSATION_ID,
            "artifact": artifact,
        })),
    )
    .await;

    let builder_create = next_provider_request(&mut reader, MOCK).await;
    let builder_id = builder_create["request_id"].as_str().unwrap().to_owned();
    send_event(
        &mut stdin,
        obj(json!({"kind": "conversation.provider.event", "provider": MOCK, "request_id": builder_id, "event": "error", "message": "partial builder notes"})),
    )
    .await;

    let (reviewer_create, reviewer_facts) =
        next_provider_request_with_facts(&mut reader, MOCK).await;
    let reviewer_id = reviewer_create["request_id"].as_str().unwrap().to_owned();
    let reviewer_history = facts_json(&reviewer_facts);
    assert!(
        reviewer_history.contains("partial builder notes"),
        "builder output was not recorded before the reviewer invocation"
    );
    complete_chat(
        &mut reader,
        &mut stdin,
        &reviewer_id,
        r#"{"assessment":"continue from partial work"}"#,
    )
    .await;
    let result = next_event_of_kind(&mut reader, "mag.run_result").await;
    assert_typed_result(&result);
    assert_eq!(
        result.pointer_str("/result/value/value/assessment"),
        Some("continue from partial work")
    );
    shutdown(stdin, child).await;
}

fn assert_output_tools(request: &Map<String, Value>) {
    assert!(request.get("output_schema").is_none());
    let specs = request["tool_specs"]
        .as_array()
        .expect("intrinsic output definitions");
    for name in ["write_output", "submit_output"] {
        assert!(specs
            .iter()
            .any(|spec| spec["name"] == name && spec["owner"] == "mag-runtime"));
    }
}

fn output_write(text: &str, validate: bool) -> Value {
    static NEXT_WRITE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = format!(
        "draft-write-{}",
        NEXT_WRITE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    json!({"tool_calls": [{"id": id, "name": "write_output", "args": {"new_string": text, "validate": validate}}]})
}

async fn complete_chat(
    reader: &mut ProcessReader,
    stdin: &mut ChildStdin,
    request_id: &str,
    text: &str,
) {
    send_event(
        stdin,
        completed("mock-provider", request_id, output_write(text, true)),
    )
    .await;
    let (request, facts) = next_provider_request_with_facts(reader, "mock-provider").await;
    assert_output_tools(&request);
    let receipt = facts
        .iter()
        .filter(|fact| fact["kind"] == "tool_result_recorded")
        .filter_map(|fact| {
            fact["result"]
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
        })
        .find(|receipt| receipt["operation"] == "write")
        .expect("draft write receipt");
    assert_eq!(receipt["write"], "saved", "{receipt}");
    assert_eq!(
        receipt["validation"]["status"], "valid",
        "canonical output fixture rejected: {receipt}"
    );
    send_event(
        stdin,
        completed(
            "mock-provider",
            request["request_id"].as_str().unwrap(),
            json!({"tool_calls": [{"id": "draft-submit", "name": "submit_output", "args": {}}]}),
        ),
    )
    .await;
}

async fn complete_chat_recording(
    reader: &mut ProcessReader,
    stdin: &mut ChildStdin,
    request_id: &str,
    text: &str,
    trace: &mut Vec<String>,
    events: &mut Vec<Value>,
) {
    send_event(
        stdin,
        completed("mock-provider", request_id, output_write(text, true)),
    )
    .await;
    let (request, facts) =
        next_provider_request_recording(reader, "mock-provider", trace, events).await;
    assert_output_tools(&request);
    let receipt = facts
        .iter()
        .filter(|fact| fact["kind"] == "tool_result_recorded")
        .filter_map(|fact| {
            fact["result"]
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
        })
        .find(|receipt| receipt["operation"] == "write")
        .expect("draft write receipt");
    assert_eq!(receipt["write"], "saved", "{receipt}");
    assert_eq!(
        receipt["validation"]["status"], "valid",
        "canonical output fixture rejected: {receipt}"
    );
    send_event(
        stdin,
        completed(
            "mock-provider",
            request["request_id"].as_str().unwrap(),
            json!({"tool_calls": [{"id": "draft-submit", "name": "submit_output", "args": {}}]}),
        ),
    )
    .await;
}

fn dynamic_behavior_fixture() -> Value {
    serde_json::from_str(include_str!(
        "fixtures/dynamic-operations-current-behavior.json"
    ))
    .expect("dynamic operations behavior fixture is valid JSON")
}

fn assert_dynamic_program_envelope(artifact: &Value) {
    assert_eq!(artifact["format"], "nefor.mag");
    assert_eq!(artifact["version"], 4);
    assert_eq!(artifact["kind"], "program");
    let program = artifact["program"].as_object().expect("program payload");
    let operations = program["operations"]
        .as_array()
        .expect("ordered operations");
    assert_eq!(operations.len(), 1);
    let operation = &operations[0];
    assert_eq!(operation["id"], "expand.expand");
    assert_eq!(operation["on"]["endpoint"]["value"]["id"], "expand.input");
    assert_eq!(operation["on"]["endpoint"]["constructor"], "ActorEndpoint");
    assert_eq!(operation["on"]["wire"], "nefor.dynamic.Indexed");
    assert!(operation["on"]["type_id"]
        .as_str()
        .is_some_and(|value| value.starts_with("sha256:")));
    let expressions = operation["expressions"]
        .as_array()
        .expect("flat expressions");
    let shapes = expressions
        .iter()
        .filter_map(|expression| expression.get("constructor").and_then(Value::as_str))
        .map(|constructor| match constructor {
            "Trigger" => "trigger",
            "Capture" => "capture",
            "Field" => "field",
            "IntToDecimalString" => "int_to_decimal_string",
            "ConcatStrings" => "concat",
            other => panic!("unknown dynamic expression constructor {other}"),
        })
        .collect::<Vec<_>>();
    for required in [
        "trigger",
        "capture",
        "field",
        "int_to_decimal_string",
        "concat",
    ] {
        assert!(
            shapes.contains(&required),
            "missing {required} expression: {shapes:?}"
        );
    }
    let payloads = expressions
        .iter()
        .map(|expression| expression.get("value").expect("expression payload"))
        .collect::<Vec<_>>();
    let ids = payloads
        .iter()
        .map(|expression| expression["id"].as_str().expect("expression id"))
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), expressions.len());
    assert!(ids.iter().all(|id| !id.is_empty()));
    let unique_ids = ids
        .iter()
        .copied()
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(unique_ids.len(), ids.len(), "expression ids are unique");
    for (index, expression) in payloads.iter().enumerate() {
        let references = expression
            .get("record")
            .and_then(Value::as_str)
            .into_iter()
            .chain(expression.get("value").and_then(Value::as_str))
            .chain(
                expression
                    .get("values")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
        for reference in references {
            let position = ids
                .iter()
                .position(|candidate| *candidate == reference)
                .expect("expression reference resolves");
            assert!(position < index, "expressions are topologically ordered");
        }
    }
    let template_actors = operation["template"]["actors"]
        .as_array()
        .expect("template actors");
    let slots = template_actors
        .iter()
        .map(|actor| actor["slot"].as_str().expect("actor slot"))
        .collect::<Vec<_>>();
    assert_eq!(
        slots,
        [
            "worker.entry",
            "worker.llm",
            "worker.inbox",
            "traverse.result",
        ]
    );
    assert_eq!(
        operation["template"]["actor_reference_relocations"],
        json!([])
    );
    let inbox = template_actors
        .iter()
        .find(|actor| actor["slot"] == "worker.inbox")
        .expect("inbox template actor");
    assert_eq!(inbox["params"]["value"]["one_shot"], true);
    let template_routes = operation["template"]["routes"]
        .as_array()
        .expect("template routes");
    assert_eq!(template_routes.len(), 7);
    assert!(template_routes.iter().all(|route| {
        route.pointer("/from/endpoint/constructor").is_some()
            && route.pointer("/to/endpoint/constructor").is_some()
            && route.get("transforms").and_then(Value::as_array).is_some()
    }));
    let template_messages = operation["template"]["messages"]
        .as_array()
        .expect("template messages");
    assert_eq!(template_messages.len(), 1);
    let input_message = &template_messages[0];
    assert_eq!(
        input_message.pointer("/to/endpoint/value/slot"),
        Some(&json!("worker.entry"))
    );
    assert_eq!(input_message["content"]["constructor"], "Expression");
    let content_expression = input_message["content"]["value"]
        .as_str()
        .expect("message expression id");
    let payload_expression = expressions
        .iter()
        .find(|expression| expression["value"]["id"] == content_expression)
        .expect("message references a declared expression");
    assert_eq!(payload_expression["constructor"], "Field");
    assert_eq!(payload_expression["value"]["field"], "value");
    assert!(operation.get("fn").is_none());
    assert!(operation.get("source").is_none());
    assert!(operation.get("bytecode").is_none());
}

async fn load_dynamic_program(
    reader: &mut ProcessReader,
    stdin: &mut ChildStdin,
    load_id: &str,
) -> Map<String, Value> {
    send_event(
        stdin,
        obj(json!({
            "kind": "mag.load",
            "id": load_id,
            "source_dir": fixture_dir().to_string_lossy(),
            "module_roots": module_roots(),
            "entry": "dynamic-tasks.mag",
        })),
    )
    .await;
    let loaded = next_event_of_kind(reader, "mag.loaded").await;
    assert_eq!(loaded["in_reply_to"], load_id);
    assert_dynamic_program_envelope(&loaded["artifact"]);
    assert!(
        loaded["hash"]
            .as_str()
            .is_some_and(|hash| hash.starts_with("sha256:")),
        "compiled artifacts carry a content identity: {loaded:?}"
    );
    loaded
}

fn request_actor(request: &ProviderRequest) -> &str {
    &request.actor_id
}

fn assert_occurrence_actor(actor_id: &str, original_actor: &str, index: usize) {
    assert!(
        actor_id.starts_with("traverse:6:expand"),
        "runtime id is traversal-qualified: {actor_id}"
    );
    assert!(
        actor_id.contains(original_actor),
        "runtime id preserves original actor identity {original_actor}: {actor_id}"
    );
    assert!(
        actor_id.ends_with(&format!(":{index}")),
        "runtime id preserves occurrence index {index}: {actor_id}"
    );
}

fn structured_input<'a>(facts: &'a [Value], actor_id: &str) -> &'a Value {
    facts
        .iter()
        .find_map(|fact| {
            (fact.get("actor_id").and_then(Value::as_str) == Some(actor_id)
                && fact.get("kind").and_then(Value::as_str) == Some("content_chunk_appended")
                && fact.pointer("/chunk/kind") == Some(&json!("structured")))
            .then(|| {
                let data = fact.pointer("/chunk/data")?;
                Some(data.get("value").unwrap_or(data))
            })
            .flatten()
        })
        .expect("actor receives one structured input record")
}

async fn next_provider_request_recording(
    reader: &mut ProcessReader,
    provider: &str,
    trace: &mut Vec<String>,
    events: &mut Vec<Value>,
) -> (ProviderRequest, Vec<Value>) {
    loop {
        let body = next_event(reader, "conversation.provider.invoke.request").await;
        events.push(Value::Object(body.clone()));
        let kind = body
            .get("kind")
            .and_then(Value::as_str)
            .expect("event kind")
            .to_owned();
        trace.push(kind.clone());
        match kind.as_str() {
            "conversation.fact.append" => {
                // read_outgoing retains facts across interleaved actor requests.
            }
            "conversation.provider.invoke.request" => {
                assert_thin_provider_request(&body, provider);
                return reader.provider_round(body);
            }
            "mag.error" | "mag.run_failed" => {
                panic!("MAG failure while expecting provider request: {body:?}");
            }
            "mag.run_result" if body.get("status").and_then(Value::as_str) != Some("completed") => {
                panic!("MAG run settled while expecting provider request: {body:?}");
            }
            _ => {}
        }
    }
}

async fn next_event_of_kind_recording(
    reader: &mut ProcessReader,
    kind: &str,
    trace: &mut Vec<String>,
    events: &mut Vec<Value>,
) -> Map<String, Value> {
    loop {
        let body = next_event(reader, kind).await;
        events.push(Value::Object(body.clone()));
        let actual = body
            .get("kind")
            .and_then(Value::as_str)
            .expect("event kind")
            .to_owned();
        trace.push(actual.clone());
        if actual == kind {
            return body;
        }
        if matches!(actual.as_str(), "mag.error" | "mag.run_failed") {
            panic!("MAG failure while expecting {kind}: {body:?}");
        }
    }
}

fn assert_materialized_item(events: &[Value], expected: &Value, index: usize) {
    let spawned = events
        .iter()
        .filter(|event| event["kind"] == "mag.actor_spawned")
        .collect::<Vec<_>>();
    let actor_for_slot = |slot: &str| {
        spawned
            .iter()
            .copied()
            .find(|event| {
                event["id"].as_str().is_some_and(|id| {
                    id.starts_with("traverse:6:expand")
                        && id.contains(slot)
                        && id.ends_with(&format!(":{index}"))
                })
            })
            .unwrap_or_else(|| panic!("missing occurrence {index} actor for slot {slot}"))
    };

    for actor in expected["actors"].as_array().expect("fixture actors") {
        let slot = actor["slot"].as_str().expect("fixture actor slot");
        let materialized = actor_for_slot(slot);
        assert_occurrence_actor(materialized["id"].as_str().unwrap(), slot, index);
        assert_eq!(materialized["factory"], actor["factory"]);
        assert_eq!(materialized["spec"]["params"]["system"], actor["system"]);
    }

    assert_eq!(
        actor_for_slot("worker.inbox")["spec"]["params"]["one_shot"],
        true
    );
    let result = actor_for_slot("traverse.result");
    assert_eq!(result["spec"]["params"]["index"], index);
    assert!(result["spec"]["params"]["collection"]
        .as_str()
        .is_some_and(|collection| !collection.is_empty()));

    let actors_with_routes = spawned
        .iter()
        .filter(|event| event["spec"].get("routes").is_some())
        .map(|event| json!({"id": event["id"], "routes": event["spec"]["routes"]}))
        .collect::<Vec<_>>();
    assert!(
        actors_with_routes.is_empty(),
        "artifact-v3 actors do not own routes: {actors_with_routes:?}"
    );

    let entry = actor_for_slot("worker.entry");
    let message = &expected["message"];
    assert!(events
        .iter()
        .any(|event| { event["kind"] == "mag.firing" && event["id"] == entry["id"] }));
    assert_eq!(entry["spec"]["input"]["wire"], message["kind"]);

    let occurrence_ids = expected["actors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|actor| actor_for_slot(actor["slot"].as_str().unwrap())["id"].clone())
        .collect::<std::collections::HashSet<_>>();
    let node_paths = events
        .iter()
        .filter(|event| event["kind"] == "mag.nodes_declared")
        .flat_map(|event| event["nodes"].as_array().into_iter().flatten())
        .filter(|node| {
            node["members"]
                .as_array()
                .is_some_and(|members| members.iter().any(|id| occurrence_ids.contains(id)))
        })
        .map(|node| node["path"].clone())
        .collect::<Vec<_>>();
    assert_eq!(node_paths.len(), occurrence_ids.len());
    let trigger_path = events
        .iter()
        .filter(|event| event["kind"] == "mag.nodes_declared")
        .flat_map(|event| event["nodes"].as_array().into_iter().flatten())
        .find(|node| {
            node["members"]
                .as_array()
                .is_some_and(|members| members.contains(&json!("expand.input")))
        })
        .and_then(|node| node["path"].as_array())
        .expect("traversal trigger has a declared logical owner");
    assert!(
        node_paths.iter().all(|path| {
            path.as_array().is_some_and(|segments| {
                segments.starts_with(trigger_path)
                    && segments
                        .get(trigger_path.len())
                        .and_then(Value::as_str)
                        .is_some_and(|segment| segment.ends_with(&format!(":{index}")))
            })
        }),
        "occurrence nodes use traversal-qualified logical paths: {node_paths:?}"
    );
}

#[tokio::test]
async fn dynamic_tasks_real_agents_complete_out_of_order_and_preserve_planner_order() {
    let data_dir = std::env::temp_dir().join(format!("mag-dynamic-tasks-{}", std::process::id()));
    std::fs::remove_dir_all(&data_dir).ok();
    std::fs::create_dir_all(&data_dir).unwrap();
    let mut child = spawn_mag(&data_dir).await;
    let (mut stdin, mut reader) = ProcessReader::new(regression_conversation_process::attach(
        &mut child,
        "libs.compositors.openai-translator",
        Some(CONVERSATION_ID),
    ));
    expect_ready(&mut reader).await;
    let assert_snapshot = |request: &Map<String, Value>| {
        assert_eq!(
            request.get("model").and_then(Value::as_str),
            Some("snapshot-dynamic")
        );
        assert_eq!(
            request.get("reasoning_effort").and_then(Value::as_str),
            Some("high")
        );
    };
    let loaded = load_dynamic_program(&mut reader, &mut stdin, "dynamic-load").await;
    let artifact = &loaded["artifact"];
    let initial = artifact
        .pointer("/program/initial")
        .expect("program envelope initial");
    assert_eq!(
        initial
            .pointer("/messages/0/to/endpoint/value/id")
            .and_then(Value::as_str),
        Some("task")
    );
    assert_eq!(
        initial
            .pointer("/messages/0/content/value/kind")
            .and_then(Value::as_str),
        Some("mag.Unit")
    );
    let fixture = dynamic_behavior_fixture();
    let mut lifecycle_trace = Vec::new();
    let mut observed_events = Vec::new();
    send_event(
        &mut stdin,
        obj(json!({"kind":"mag.execute","id":"dynamic-exec",
      "run_id":"dynamic-run","run_name":"dynamic-tasks","session_id":SESSION_ID,
      "principal":"lead","conversation_id":CONVERSATION_ID,"artifact":loaded["artifact"].clone(),
      "model_snapshot":model_snapshot("mock-provider", "snapshot-dynamic")})),
    )
    .await;

    let (planner, _) = next_provider_request_recording(
        &mut reader,
        "mock-provider",
        &mut lifecycle_trace,
        &mut observed_events,
    )
    .await;
    assert_eq!(request_actor(&planner), "planner.llm");
    assert_snapshot(&planner);
    let planner_id = planner["request_id"].as_str().unwrap().to_owned();
    complete_chat_recording(&mut reader, &mut stdin, &planner_id,
      r#"[{"task":"same","description":"repeated","dependent_tasks":[]},{"task":"same","description":"repeated","dependent_tasks":[] }]"#, &mut lifecycle_trace, &mut observed_events).await;

    let (first, first_facts) = next_provider_request_recording(
        &mut reader,
        "mock-provider",
        &mut lifecycle_trace,
        &mut observed_events,
    )
    .await;
    let (second, second_facts) = next_provider_request_recording(
        &mut reader,
        "mock-provider",
        &mut lifecycle_trace,
        &mut observed_events,
    )
    .await;
    let first_actor = request_actor(&first);
    let second_actor = request_actor(&second);
    assert_occurrence_actor(first_actor, "worker.llm", 0);
    assert_occurrence_actor(second_actor, "worker.llm", 1);
    assert_ne!(
        first_actor, second_actor,
        "equal values retain occurrence identity"
    );
    let expected_system = fixture["scenarios"]["multiple"]["worker_system"]
        .as_str()
        .expect("worker system fixture");
    for (facts, actor, index) in [
        (&first_facts, first_actor, 0usize),
        (&second_facts, second_actor, 1usize),
    ] {
        assert!(
            facts_json(facts).contains(expected_system),
            "each occurrence keeps the ordinary agent's authored system prompt: {facts:?}"
        );
        assert_eq!(
            structured_input(facts, actor),
            &json!({"task":"same","description":"repeated","dependent_tasks":[]}),
            "occurrence {index} receives the intact Task record"
        );
    }
    assert_snapshot(&first);
    assert_snapshot(&second);
    let first_id = first["request_id"].as_str().unwrap().to_owned();
    let second_id = second["request_id"].as_str().unwrap().to_owned();
    assert_ne!(
        first_id, second_id,
        "parallel workers have distinct request ids"
    );
    // Equal planner values retain occurrence identity; completion order is two,one.
    assert_eq!(
        json!([1, 0]),
        fixture["scenarios"]["multiple"]["completion_order"]
    );
    complete_chat_recording(
        &mut reader,
        &mut stdin,
        &second_id,
        r#"{"task":"same","description":"done second"}"#,
        &mut lifecycle_trace,
        &mut observed_events,
    )
    .await;
    complete_chat_recording(
        &mut reader,
        &mut stdin,
        &first_id,
        r#"{"task":"same","description":"done first"}"#,
        &mut lifecycle_trace,
        &mut observed_events,
    )
    .await;

    let (summary_create, summary_facts) = next_provider_request_recording(
        &mut reader,
        "mock-provider",
        &mut lifecycle_trace,
        &mut observed_events,
    )
    .await;
    assert_eq!(request_actor(&summary_create), "summarizer.llm");
    assert_snapshot(&summary_create);
    assert_output_tools(&summary_create);
    let summary_id = summary_create["request_id"].as_str().unwrap().to_owned();
    let ordered = summary_facts
        .iter()
        .find_map(|fact| {
            (fact.get("actor_id").and_then(Value::as_str) == Some("summarizer.llm")
                && fact.get("kind").and_then(Value::as_str) == Some("content_chunk_appended"))
            .then(|| {
                let data = fact.pointer("/chunk/data")?;
                data.as_array()
                    .or_else(|| data.get("value").and_then(Value::as_array))
            })
            .flatten()
        })
        .expect("ordered worker results are canonical summarizer input");
    // The dynamic item type is a nominal ADT, so each ordered value retains
    // its constructor evidence instead of erasing WorkerResult vs AgentError.
    assert_eq!(ordered[0]["constructor"], "Ok");
    assert_eq!(ordered[1]["constructor"], "Ok");
    assert_eq!(ordered[0]["value"]["task"], "same");
    assert_eq!(ordered[1]["value"]["task"], "same");
    assert_eq!(
        json!([
            ordered[0]["value"]["description"],
            ordered[1]["value"]["description"]
        ]),
        fixture["scenarios"]["multiple"]["summary_order"]
    );
    complete_chat_recording(
        &mut reader,
        &mut stdin,
        &summary_id,
        r#"{"content":"done"}"#,
        &mut lifecycle_trace,
        &mut observed_events,
    )
    .await;
    let result = next_event_of_kind_recording(
        &mut reader,
        "mag.run_result",
        &mut lifecycle_trace,
        &mut observed_events,
    )
    .await;
    assert_eq!(
        result["status"], fixture["scenarios"]["multiple"]["terminal_status"],
        "{result:?}"
    );
    assert_typed_result(&result);
    assert_eq!(
        result["result"]["value"]["value"]["content"],
        fixture["scenarios"]["multiple"]["terminal_content"]
    );
    assert_materialized_item(&observed_events, &fixture["item_delta"], 0);
    assert_materialized_item(&observed_events, &fixture["item_delta"], 1);
    let ids_for = |index: usize| {
        observed_events
            .iter()
            .filter_map(|event| {
                let id = event["id"].as_str()?;
                (event["kind"] == "mag.actor_spawned"
                    && id.starts_with("traverse:6:expand")
                    && id.ends_with(&format!(":{index}")))
                .then_some(id)
            })
            .collect::<std::collections::HashSet<_>>()
    };
    let first_occurrence = ids_for(0);
    let second_occurrence = ids_for(1);
    assert_eq!(first_occurrence.len(), 4);
    assert_eq!(second_occurrence.len(), 4);
    assert!(
        first_occurrence.is_disjoint(&second_occurrence),
        "equal values materialize disjoint actor constellations"
    );
    // Collection completion is a routed value, not a graph modification.
    // The fold applies the initial program, each occurrence, and the final reap.
    let applied = observed_events
        .iter()
        .filter(|event| event["kind"] == "mag.modification_applied")
        .collect::<Vec<_>>();
    assert_eq!(
        applied.len(),
        4,
        "initial program, two occurrences, teardown"
    );
    fn spawned_by(event: &Value) -> std::collections::HashSet<&str> {
        event["spawned"]
            .as_array()
            .expect("applied modification lists spawned actors")
            .iter()
            .map(|id| id.as_str().expect("spawned actor id"))
            .collect::<std::collections::HashSet<_>>()
    }
    let initial_ids = initial["actors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|actor| actor["id"].as_str().unwrap())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(spawned_by(applied[0]), initial_ids);
    assert_eq!(spawned_by(applied[1]), first_occurrence);
    assert_eq!(spawned_by(applied[2]), second_occurrence);
    // Empty Lua tables may be encoded as either an empty object or array.
    let empty_collection = |value: &Value| value == &json!({}) || value == &json!([]);
    for modification in &applied[..3] {
        assert!(empty_collection(&modification["killed"]));
    }
    assert!(empty_collection(&applied[3]["spawned"]));
    assert_eq!(
        lifecycle_trace.last().map(String::as_str),
        Some("mag.run_result"),
        "the terminal result closes the observed lifecycle"
    );
    let completed_at = observed_events
        .iter()
        .position(|event| event["kind"] == "mag.run_complete")
        .expect("run completion precedes teardown");
    let mut killed_ids = std::collections::HashSet::new();
    for (position, event) in observed_events.iter().enumerate() {
        if event["kind"] == "mag.actor_killed" {
            assert!(position > completed_at, "no actor is killed during work");
            assert_eq!(
                event["reason"], fixture["scenarios"]["actor_teardown_reason"],
                "completed-run cleanup is not an interruption"
            );
            assert!(killed_ids.insert(event["id"].as_str().unwrap()));
        }
    }
    let all_ids = initial_ids
        .union(&first_occurrence)
        .copied()
        .chain(second_occurrence.iter().copied())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(
        killed_ids, all_ids,
        "teardown reaps every actor exactly once"
    );
    assert_eq!(
        applied[3]["killed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect::<std::collections::HashSet<_>>(),
        killed_ids,
        "the final modification owns all teardown kills"
    );
    shutdown(stdin, child).await;
}

#[tokio::test]
async fn dynamic_tasks_zero_uses_empty_collection_identity_and_reaches_summarizer() {
    let data_dir = std::env::temp_dir().join(format!("mag-dynamic-zero-{}", std::process::id()));
    std::fs::remove_dir_all(&data_dir).ok();
    std::fs::create_dir_all(&data_dir).unwrap();
    let mut child = spawn_mag(&data_dir).await;
    let (mut stdin, mut reader) = ProcessReader::new(regression_conversation_process::attach(
        &mut child,
        "libs.compositors.openai-translator",
        Some(CONVERSATION_ID),
    ));
    expect_ready(&mut reader).await;
    let loaded = load_dynamic_program(&mut reader, &mut stdin, "zero-load").await;
    send_event(
        &mut stdin,
        obj(
            json!({"kind":"mag.execute","id":"zero-exec","run_id":"zero-run",
      "run_name":"zero","session_id":SESSION_ID,"principal":"lead","conversation_id":CONVERSATION_ID,
      "artifact":loaded["artifact"].clone(),}),
        ),
    )
    .await;
    let planner = next_provider_request(&mut reader, "mock-provider").await;
    assert_eq!(request_actor(&planner), "planner.llm");
    complete_chat(
        &mut reader,
        &mut stdin,
        planner["request_id"].as_str().unwrap(),
        r#"[]"#,
    )
    .await;
    let summary = loop {
        let event = next_event(&mut reader, "zero summary create").await;
        if let Some(id) = event.get("id").and_then(Value::as_str) {
            assert!(
                !id.starts_with("traverse:6:expand"),
                "zero branch spawned worker actor {id}"
            );
        }
        if event.get("kind").and_then(Value::as_str) == Some("conversation.provider.invoke.request")
        {
            assert_thin_provider_request(&event, "mock-provider");
            let (event, _) = reader.provider_round(event);
            assert_eq!(request_actor(&event), "summarizer.llm");
            break event;
        }
    };
    let summary_id = summary["request_id"].as_str().unwrap().to_owned();
    complete_chat(
        &mut reader,
        &mut stdin,
        &summary_id,
        r#"{"content":"empty"}"#,
    )
    .await;
    let result = loop {
        let event = next_event(&mut reader, "zero terminal result").await;
        if let Some(id) = event.get("id").and_then(Value::as_str) {
            assert!(
                !id.starts_with("traverse:6:expand"),
                "zero branch spawned worker actor {id}"
            );
        }
        if event.get("kind").and_then(Value::as_str) == Some("mag.run_result") {
            break event;
        }
    };
    let fixture = dynamic_behavior_fixture();
    assert_eq!(
        result["status"],
        fixture["scenarios"]["zero"]["terminal_status"]
    );
    assert_typed_result(&result);
    assert_eq!(
        result["result"]["value"]["value"]["content"],
        fixture["scenarios"]["zero"]["terminal_content"]
    );
    shutdown(stdin, child).await;
}

#[tokio::test]
async fn dynamic_tasks_one_runs_one_real_worker_and_static_summarizer() {
    let data_dir = std::env::temp_dir().join(format!("mag-dynamic-one-{}", std::process::id()));
    std::fs::remove_dir_all(&data_dir).ok();
    std::fs::create_dir_all(&data_dir).unwrap();
    let mut child = spawn_mag(&data_dir).await;
    let (mut stdin, mut reader) = ProcessReader::new(regression_conversation_process::attach(
        &mut child,
        "libs.compositors.openai-translator",
        Some(CONVERSATION_ID),
    ));
    expect_ready(&mut reader).await;
    let loaded = load_dynamic_program(&mut reader, &mut stdin, "one-load").await;
    let artifact = loaded["artifact"].clone();
    send_event(
        &mut stdin,
        obj(
            json!({"kind":"mag.execute","id":"one-exec","run_id":"one-run",
      "run_name":"one","session_id":SESSION_ID,"principal":"lead","conversation_id":CONVERSATION_ID,
      "artifact":artifact}),
        ),
    )
    .await;
    let planner = next_provider_request(&mut reader, "mock-provider").await;
    assert_eq!(request_actor(&planner), "planner.llm");
    complete_chat(
        &mut reader,
        &mut stdin,
        planner["request_id"].as_str().unwrap(),
        r#"[{"task":"duplicate","description":"only","dependent_tasks":[]}]"#,
    )
    .await;
    let (worker, worker_facts) =
        next_provider_request_with_facts(&mut reader, "mock-provider").await;
    let fixture = dynamic_behavior_fixture();
    let worker_actor = request_actor(&worker);
    assert_occurrence_actor(worker_actor, "worker.llm", 0);
    assert_eq!(
        structured_input(&worker_facts, worker_actor),
        &json!({"task":"duplicate","description":"only","dependent_tasks":[]}),
        "the ordinary worker receives the planner's Task record intact"
    );
    assert!(worker["request_id"].as_str().is_some());
    complete_chat(
        &mut reader,
        &mut stdin,
        worker["request_id"].as_str().unwrap(),
        r#"{"task":"duplicate","description":"done"}"#,
    )
    .await;
    let summary = next_provider_request(&mut reader, "mock-provider").await;
    assert_eq!(request_actor(&summary), "summarizer.llm");
    complete_chat(
        &mut reader,
        &mut stdin,
        summary["request_id"].as_str().unwrap(),
        r#"{"content":"one done"}"#,
    )
    .await;
    let result = next_event_of_kind(&mut reader, "mag.run_result").await;
    assert_eq!(
        result["status"],
        fixture["scenarios"]["one"]["terminal_status"]
    );
    assert_typed_result(&result);
    assert_eq!(
        result["result"]["value"]["value"]["content"],
        fixture["scenarios"]["one"]["terminal_content"]
    );
    shutdown(stdin, child).await;
}

#[tokio::test]
async fn retained_dynamic_program_survives_source_disposal_and_process_restart() {
    let root = std::env::temp_dir().join(format!("mag-retained-program-{}", std::process::id()));
    std::fs::remove_dir_all(&root).ok();
    let source = root.join("source/agentic-loop");
    std::fs::create_dir_all(&source).expect("create temporary source");
    std::fs::copy(
        fixture_dir().join("dynamic-tasks.mag"),
        source.join("dynamic-tasks.mag"),
    )
    .expect("copy operation-bearing source");
    let core_modules = root.join("modules/core");
    let nefor_modules = root.join("modules/nefor");
    let config_modules = root.join("modules/config");
    copy_tree(&module_roots()[0], &core_modules);
    copy_tree(&module_roots()[1], &nefor_modules);
    copy_tree(&module_roots()[2], &config_modules);
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).expect("create data dir");

    let mut compiler_process = spawn_mag(&data_dir).await;
    let (mut compiler_stdin, mut compiler_reader) =
        ProcessReader::new(regression_conversation_process::attach(
            &mut compiler_process,
            "libs.compositors.openai-translator",
            Some(CONVERSATION_ID),
        ));
    expect_ready(&mut compiler_reader).await;
    std::fs::write(root.join("source/mag.toml"), "version = 1\n").unwrap();
    let mut retained = None;
    for status in ["miss", "hit", "bypass"] {
        send_event(
            &mut compiler_stdin,
            obj(json!({
                "kind":"mag.build", "id":"retained-load",
                "project_root":root.join("source"),
                "cache_dir":root.join("cache"), "no_cache":status == "bypass",
                "module_roots":[core_modules, nefor_modules, config_modules],
                "entry":"agentic-loop/dynamic-tasks.mag"
            })),
        )
        .await;
        let loaded = next_event_of_kind(&mut compiler_reader, "mag.loaded").await;
        assert_eq!(loaded["build"]["status"], status);
        let result = (loaded["artifact"].clone(), loaded["hash"].clone());
        if let Some(previous) = &retained {
            assert_eq!(&result, previous);
        }
        retained = Some(result);
    }
    let artifact = retained.unwrap().0;
    assert_dynamic_program_envelope(&artifact);
    shutdown(compiler_stdin, compiler_process).await;

    std::fs::remove_dir_all(root.join("source")).expect("dispose source tree");
    std::fs::remove_dir_all(root.join("modules")).expect("dispose module roots");
    std::fs::remove_dir_all(root.join("cache")).expect("dispose build cache");

    let mut runtime_process = spawn_mag(&data_dir).await;
    let (mut stdin, mut reader) = ProcessReader::new(regression_conversation_process::attach(
        &mut runtime_process,
        "libs.compositors.openai-translator",
        Some(CONVERSATION_ID),
    ));
    expect_ready(&mut reader).await;
    for run_id in ["retained-a", "retained-b"] {
        send_event(
            &mut stdin,
            obj(json!({
                "kind":"mag.execute", "id":format!("{run_id}-exec"), "run_id":run_id,
                "run_name":"retained", "session_id":SESSION_ID, "principal":"lead",
                "conversation_id":CONVERSATION_ID, "artifact":artifact.clone()
            })),
        )
        .await;
    }
    let planner_a = next_provider_request(&mut reader, "mock-provider").await;
    let planner_b = next_provider_request(&mut reader, "mock-provider").await;
    assert_eq!(request_actor(&planner_a), "planner.llm");
    assert_eq!(request_actor(&planner_b), "planner.llm");
    for planner in [&planner_a, &planner_b] {
        let run = planner.run_id.as_str();
        send_event(
            &mut stdin,
            completed(
                "mock-provider",
                planner["request_id"].as_str().unwrap(),
                output_write(
                    &json!([{"task":run,"description":run,"dependent_tasks":[]}]).to_string(),
                    true,
                ),
            ),
        )
        .await;
    }
    let planner_submit_a = next_provider_request(&mut reader, "mock-provider").await;
    let planner_submit_b = next_provider_request(&mut reader, "mock-provider").await;
    for planner in [&planner_submit_a, &planner_submit_b] {
        send_event(&mut stdin, completed("mock-provider", planner["request_id"].as_str().unwrap(),
            json!({"tool_calls": [{"id": "submit-planner", "name": "submit_output", "args": {}}]}))).await;
    }
    let worker_a = next_provider_request(&mut reader, "mock-provider").await;
    let worker_b = next_provider_request(&mut reader, "mock-provider").await;
    assert_ne!(worker_a.run_id, worker_b.run_id);
    for worker in [&worker_b, &worker_a] {
        assert_occurrence_actor(request_actor(worker), "worker.llm", 0);
        let run = worker.run_id.as_str();
        send_event(
            &mut stdin,
            completed(
                "mock-provider",
                worker["request_id"].as_str().unwrap(),
                output_write(
                    &json!({"task":run,"description":format!("done-{run}")}).to_string(),
                    true,
                ),
            ),
        )
        .await;
    }
    let worker_submit_b = next_provider_request(&mut reader, "mock-provider").await;
    let worker_submit_a = next_provider_request(&mut reader, "mock-provider").await;
    for worker in [&worker_submit_b, &worker_submit_a] {
        send_event(&mut stdin, completed("mock-provider", worker["request_id"].as_str().unwrap(),
            json!({"tool_calls": [{"id": "submit-worker", "name": "submit_output", "args": {}}]}))).await;
    }
    let mut trace = Vec::new();
    let mut events = Vec::new();
    let mut summaries = Vec::new();
    for _ in 0..2 {
        let (summary, facts) =
            next_provider_request_recording(&mut reader, "mock-provider", &mut trace, &mut events)
                .await;
        assert_eq!(request_actor(&summary), "summarizer.llm");
        let run = summary.run_id.as_str();
        let input = facts
            .iter()
            .find_map(|fact| {
                (fact["actor_id"] == "summarizer.llm"
                    && fact["run_id"] == run
                    && fact["kind"] == "content_chunk_appended"
                    && fact.pointer("/chunk/kind") == Some(&json!("structured")))
                .then(|| fact.pointer("/chunk/data/value").unwrap())
            })
            .expect("summary receives structured worker results");
        assert_eq!(input.as_array().unwrap().len(), 1);
        assert_eq!(
            input[0]["value"],
            json!({"task":run,"description":format!("done-{run}")})
        );
        summaries.push(summary);
    }
    for summary in &summaries {
        let run = summary.run_id.as_str();
        send_event(
            &mut stdin,
            completed(
                "mock-provider",
                summary["request_id"].as_str().unwrap(),
                output_write(
                    &json!({"content":format!("summary-{run}")}).to_string(),
                    true,
                ),
            ),
        )
        .await;
    }
    let summary_submit_a = next_provider_request(&mut reader, "mock-provider").await;
    let summary_submit_b = next_provider_request(&mut reader, "mock-provider").await;
    for summary in [&summary_submit_a, &summary_submit_b] {
        send_event(&mut stdin, completed("mock-provider", summary["request_id"].as_str().unwrap(),
            json!({"tool_calls": [{"id": "submit-summary", "name": "submit_output", "args": {}}]}))).await;
    }
    let first = next_event_of_kind(&mut reader, "mag.run_result").await;
    let second = next_event_of_kind(&mut reader, "mag.run_result").await;
    let mut run_ids = Vec::new();
    for result in [&first, &second] {
        let run = result["run_id"].as_str().unwrap();
        run_ids.push(run);
        assert_eq!(result["status"], "completed");
        assert_typed_result(result);
        assert_eq!(
            result["result"]["value"]["value"]["content"],
            format!("summary-{run}")
        );
    }
    run_ids.sort();
    assert_eq!(run_ids, ["retained-a", "retained-b"]);
    shutdown(stdin, runtime_process).await;
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn dynamic_tasks_invalid_planner_spawns_nothing_and_returns_typed_error() {
    let data_dir = std::env::temp_dir().join(format!("mag-dynamic-invalid-{}", std::process::id()));
    std::fs::remove_dir_all(&data_dir).ok();
    std::fs::create_dir_all(&data_dir).unwrap();
    let mut child = spawn_mag(&data_dir).await;
    let (mut stdin, mut reader) = ProcessReader::new(regression_conversation_process::attach(
        &mut child,
        "libs.compositors.openai-translator",
        Some(CONVERSATION_ID),
    ));
    expect_ready(&mut reader).await;
    let loaded = load_dynamic_program(&mut reader, &mut stdin, "invalid-load").await;
    send_event(
        &mut stdin,
        obj(
            json!({"kind":"mag.execute","id":"invalid-exec","run_id":"invalid-run",
      "run_name":"invalid","session_id":SESSION_ID,"principal":"lead","conversation_id":CONVERSATION_ID,
      "artifact":loaded["artifact"].clone(),}),
        ),
    )
    .await;
    let request = next_provider_request(&mut reader, "mock-provider").await;
    assert_eq!(request_actor(&request), "planner.llm");
    send_event(
        &mut stdin,
        completed(
            "mock-provider",
            request["request_id"].as_str().unwrap(),
            output_write("not json", true),
        ),
    )
    .await;
    let mut trace = Vec::new();
    let mut rejection_window = Vec::new();
    let (request, facts) = next_provider_request_recording(
        &mut reader,
        "mock-provider",
        &mut trace,
        &mut rejection_window,
    )
    .await;
    assert_eq!(
        request_actor(&request),
        "planner.llm",
        "invalid output remains in the same planner"
    );
    assert!(facts_json(&facts).contains("not json"));
    for event in &rejection_window {
        if let Some(id) = event.get("id").and_then(Value::as_str) {
            assert!(
                !id.starts_with("traverse:6:expand"),
                "invalid output spawned dynamic actor during correction: {event:?}"
            );
        }
    }
    send_event(&mut stdin, obj(json!({"kind": "conversation.provider.event", "provider": "mock-provider", "request_id": request["request_id"], "event": "error", "message": "fixture provider unavailable"}))).await;
    let result = loop {
        let event = next_event(&mut reader, "invalid terminal result").await;
        if let Some(id) = event.get("id").and_then(Value::as_str) {
            assert!(
                !id.starts_with("traverse:6:expand"),
                "invalid branch spawned dynamic actor {id}"
            );
        }
        if event.get("kind").and_then(Value::as_str) == Some("mag.run_result") {
            break event;
        }
    };
    let fixture = dynamic_behavior_fixture();
    assert_eq!(
        result["status"], fixture["scenarios"]["invalid"]["terminal_status"],
        "{result:?}"
    );
    assert_typed_result(&result);
    assert_eq!(
        result["result"]["value"]["value"]["reason"]["constructor"],
        "ProviderError"
    );
    assert!(format!("{result:?}").contains("fixture provider unavailable"));
    shutdown(stdin, child).await;
}

trait PointerStr {
    fn pointer_str(&self, pointer: &str) -> Option<&str>;
}

impl PointerStr for Map<String, Value> {
    fn pointer_str(&self, pointer: &str) -> Option<&str> {
        let mut parts = pointer.trim_start_matches('/').splitn(2, '/');
        let first = parts.next()?;
        let v = self.get(first)?;
        match parts.next() {
            Some(rest) => v.pointer(&format!("/{rest}"))?.as_str(),
            None => v.as_str(),
        }
    }
}

async fn start_lead(
    reader: &mut ProcessReader,
    stdin: &mut ChildStdin,
    run: &str,
) -> Map<String, Value> {
    send_event(
        stdin,
        obj(json!({
            "kind": "mag.load", "id": "load", "source_dir": example_dir(),
            "module_roots": module_roots(), "entry": "mag/lead.mag", "keep": true,
        })),
    )
    .await;
    let loaded = next_event_of_kind(reader, "mag.loaded").await;
    assert!(
        loaded.get("artifact").is_none(),
        "a kept program stays in MAG"
    );
    send_event(stdin, obj(json!({
        "kind": "mag.execute", "id": "execute", "run_id": run, "session_id": SESSION_ID,
        "principal": "lead", "conversation_id": CONVERSATION_ID, "host_binding": "session-opening",
        "kept": loaded["hash"], "model_snapshot": model_snapshot(PROVIDER, "test-model"),
    }))).await;
    let started = next_event_of_kind(reader, "mag.run_started").await;
    assert_eq!(started["run_id"], run);

    started
}

#[tokio::test]
async fn a_kept_program_runs_by_its_own_hash_and_no_other() {
    let data = tempfile::tempdir().unwrap();
    let mut child = spawn_mag(data.path()).await;
    let (mut stdin, mut reader) = ProcessReader::new(regression_conversation_process::attach(
        &mut child,
        "libs.compositors.openai-translator",
        Some(CONVERSATION_ID),
    ));
    expect_ready(&mut reader).await;
    let mut kept = Vec::new();
    for (dir, entry) in [
        (example_dir(), "mag/lead.mag"),
        (fixture_dir(), "typed-task.mag"),
    ] {
        send_event(
            &mut stdin,
            obj(
                json!({"kind": "mag.load", "id": entry, "source_dir": dir, "keep": true,
                "module_roots": module_roots(), "entry": entry}),
            ),
        )
        .await;
        let loaded = next_event_of_kind(&mut reader, "mag.loaded").await;
        assert_eq!(loaded["in_reply_to"], entry);
        kept.push(loaded["hash"].clone());
    }
    assert_ne!(kept[0], kept[1]);
    let execute = |run: &str, hash: &Value| {
        obj(
            json!({"kind": "mag.execute", "id": run, "run_id": run, "session_id": SESSION_ID,
            "principal": "lead", "conversation_id": CONVERSATION_ID, "kept": hash}),
        )
    };
    // What a restarted MAG would be asked: it has kept nothing.
    let missing = json!("sha256:unknown");
    send_event(&mut stdin, execute("missing", &missing)).await;
    let rejected = next_event(&mut reader, "unknown program").await;
    assert_eq!(rejected["kind"], "mag.error");
    assert_eq!(rejected["in_reply_to"], "missing");
    let message = rejected["message"].as_str().unwrap();
    assert!(message.contains("not kept: sha256:unknown"), "{message}");
    send_event(&mut stdin, execute("typed", &kept[1])).await;
    let spawned = next_event_of_kind(&mut reader, "mag.actor_spawned").await;
    assert_eq!(spawned["run_id"], "typed");
    assert!(
        spawned["id"].as_str().unwrap().starts_with("typed-task"),
        "{}",
        spawned["id"]
    );
    shutdown(stdin, child).await;
}

#[tokio::test]
async fn shipped_lead_graph_keeps_distinct_turns_after_provider_error() {
    const PROVIDER: &str = "mock-provider";
    const RUN: &str = "hosted-model-run";
    let scratch = example_dir().join("../../tmp");
    std::fs::create_dir_all(&scratch).unwrap();
    let data = tempfile::tempdir_in(scratch).unwrap();
    let mut child = spawn_mag(data.path()).await;
    let (tx, mut native) = tokio::sync::mpsc::unbounded_channel();
    let (mut stdin, mut reader) =
        ProcessReader::new(regression_conversation_process::attach_with_backend(
            &mut child,
            "libs.compositors.openai-translator",
            Some(CONVERSATION_ID),
            move |request| tx.send(request["messages"].clone()).unwrap(),
        ));
    expect_ready(&mut reader).await;
    let started = start_lead(&mut reader, &mut stdin, RUN).await;
    let prefix = format!("{}/", started["scope"].as_str().unwrap());
    let mut ids = std::collections::HashSet::new();
    let mut check_id = |id: &Value| {
        let id = id.as_str().unwrap();
        assert!(id.starts_with(&prefix) && ids.insert(id.to_owned()), "{id}");
    };
    for (occurrence, model, effort, failed) in [
        (1, "first-model", "low", false),
        (2, "second-model", "high", true),
        (3, "third-model", "low", false),
    ] {
        let turn_id = format!("person-turn-{occurrence}");
        let prompt = format!("person prompt {occurrence}");
        let missing = json!({"present": false, "value": ""});
        send_event(&mut stdin, obj(json!({
            "kind": "mag.host.input", "id": turn_id, "run_id": RUN, "session_id": SESSION_ID,
            "host_binding": "session-opening", "port": "person",
            "packet": { "occurrence": occurrence, "value": { "constructor": "Begin", "value": {
                "occurrence": occurrence, "turn_id": turn_id,
                "selection": {"provider": PROVIDER, "model": model, "reasoning_effort": {"present": true, "value": effort}, "provider_options": {}},
                "messages": [{"content": prompt, "submission_ids": [turn_id], "delivery_id": missing,
                    "input_cause": missing, "authored_prompt": {"present": true, "value": prompt}}],
            }}},
        }))).await;
        let request = next_provider_request(&mut reader, PROVIDER).await;
        assert_eq!(request["model"], model, "{request:?}");
        assert_eq!(request["reasoning_effort"], effort, "{request:?}");
        let messages = native.try_recv().unwrap();
        assert!(!messages.to_string().contains("unused steer"), "{messages}");
        if occurrence == 2 {
            let transcript: Vec<_> = messages
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] != "system")
                .map(|m| {
                    (
                        m["role"].as_str().unwrap(),
                        m["content"].as_str(),
                        m["tool_call_id"].as_str(),
                    )
                })
                .collect();
            assert_eq!(
                transcript,
                [
                    ("user", Some("person prompt 1"), None),
                    ("assistant", Some(""), None),
                    (
                        "tool",
                        Some("read through the hosted lead"),
                        Some("lead-read")
                    ),
                    ("assistant", Some("answer 1"), None),
                    ("user", Some("person prompt 2"), None)
                ]
            );
            let tool_call = messages
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["tool_calls"].is_array())
                .unwrap();
            assert_eq!(tool_call["tool_calls"][0]["id"], "lead-read");
        }
        let request_id = request["request_id"].as_str().unwrap();
        check_id(&request["request_id"]);
        let continuation;
        let request_id = if occurrence == 1 {
            send_event(&mut stdin, completed(PROVIDER, request_id, json!({
                "tool_calls": [{"id": "lead-read", "name": "read_file", "args": {"path": "README.md"}}],
            }))).await;
            let invoke = next_event_of_kind(&mut reader, "tool-gate.tool.invoke").await;
            check_id(&invoke["id"]);
            assert_eq!(invoke["name"], "read_file");
            let owner = &invoke["invocation"];
            assert_eq!(owner["session_id"], SESSION_ID);
            assert_eq!(owner["run_id"], RUN);
            assert_eq!(owner["run_scope"], started["scope"]);
            assert_eq!(owner["principal"], "lead");
            assert_eq!(owner["conversation_id"], CONVERSATION_ID);
            assert_eq!(owner["capability_id"], invoke["id"]);
            assert_eq!(owner["actor_id"], invoke["from"]);
            let tools = request["tools"].as_array().unwrap();
            for name in [
                "read_file",
                "discover_instruction_files",
                "skill",
                "mag-write-file",
                "mag-preview",
                "mag-apply",
                "mag-status",
                "mag-terminate",
            ] {
                assert!(tools.contains(&json!(name)), "missing lead tool {name}");
            }
            for name in ["list_dir", "search_text", "bash", "mag-env", "write-review"] {
                assert!(!tools.contains(&json!(name)), "unexpected lead tool {name}");
            }
            send_event(&mut stdin, obj(json!({
                "kind": "tool.result", "id": invoke["id"], "output": "read through the hosted lead",
            }))).await;
            let (next, facts) = next_provider_request_with_facts(&mut reader, PROVIDER).await;
            assert!(
                facts.iter().any(|fact| fact["turn_id"] == turn_id
                    && fact["kind"] == "tool_result_recorded"
                    && fact["result"] == "read through the hosted lead"),
                "{facts:?}"
            );
            assert_ne!(next["request_id"], request_id);
            check_id(&next["request_id"]);
            native.try_recv().expect("tool feedback invocation");
            continuation = next;
            continuation["request_id"].as_str().unwrap()
        } else {
            request_id
        };
        if occurrence <= 2 {
            send_event(
                &mut stdin,
                obj(json!({
                    "kind":"mag.signal_node", "run_id":RUN, "node_id":"lead-model",
                    "name":"steer", "message":{"text":"unused steer"}
                })),
            )
            .await;
            let signal = next_event_of_kind(&mut reader, "graph.node.signal").await;
            assert_eq!(signal["message"]["text"], "unused steer");
        }
        if failed {
            send_event(
                &mut stdin,
                obj(
                    json!({"kind": "conversation.provider.event", "provider": PROVIDER,
                "request_id": request_id, "event": "error", "message": "temporarily unavailable"}),
                ),
            )
            .await;
        } else {
            send_event(
                &mut stdin,
                completed(
                    PROVIDER,
                    request_id,
                    json!({"text": format!("answer {occurrence}"), "finish_reason":"stop"}),
                ),
            )
            .await;
        }
        let mut report = None;
        loop {
            let event = next_event(&mut reader, "hosted turn outcome").await;
            if event["kind"] == "mag.arrival" && event["from"] == "lead-model" {
                assert_eq!(event["wire"], "nefor.llm.TurnOutput");
                let output = &event["value"]["value"];
                assert_eq!(output["constructor"], "Report");
                assert_eq!(output["value"][0], occurrence);
                assert!(report.replace(output["value"][1].clone()).is_none());
            }
            match event["kind"].as_str() {
                Some("mag.error" | "mag.run_result" | "mag.run_failed" | "mag.run_started") => {
                    panic!("unexpected graph lifecycle: {event:?}")
                }
                Some("mag.host.outcome") => {
                    assert_eq!(event["run_id"], RUN);
                    assert_eq!(event["packet"]["occurrence"], occurrence);
                    assert_eq!(report.as_ref(), Some(&event["packet"]["value"]));
                    assert_eq!(event["packet"]["value"]["constructor"], "Settled");
                    assert_eq!(
                        event["packet"]["value"]["value"]["constructor"],
                        if failed { "Error" } else { "Ok" }
                    );
                    assert_eq!(event["port"], "turns");
                    let payload = &event["packet"]["value"]["value"]["value"];
                    if failed {
                        assert_eq!(payload["reason"]["constructor"], "ProviderError");
                        assert_eq!(
                            payload["reason"]["value"]["message"],
                            "temporarily unavailable"
                        );
                    } else {
                        assert_eq!(payload, &json!(format!("answer {occurrence}")));
                    }
                    break;
                }
                _ => {}
            }
        }
        let terminal = if failed {
            "turn_failed"
        } else {
            "turn_completed"
        };
        assert!(reader.facts.iter().any(|fact| fact["kind"] == terminal
            && fact["turn_id"] == turn_id
            && fact["run_id"] == RUN));
    }
    shutdown(stdin, child).await;
}

#[tokio::test]
async fn hosted_model_stop_turn_preserves_admitted_begin() {
    check_hosted_model_stop_turn(None, false).await;
}

#[tokio::test]
async fn hosted_model_stop_turn_preserves_queued_turns_own_usage() {
    check_hosted_model_stop_turn(Some(37), false).await;
}

#[tokio::test]
async fn shipped_lead_cancel_settles_inflight_read_before_next_turn() {
    check_hosted_model_stop_turn(None, true).await;
}

const PROVIDER: &str = "mock-provider";
const RUN: &str = "hosted-model-cancel-fifo";
const INVOKE: &str = "conversation.provider.invoke.request";
const CANCEL: &str = "conversation.provider.cancel.request";
const REJECTED: &str = "mag.host.rejected";
const OUTCOME: &str = "mag.host.outcome";

// Don't filter out unexpected invocations, cancellations, or outcomes.
async fn expect_one_of(reader: &mut ProcessReader, kinds: &[&str]) -> Map<String, Value> {
    let event = timeout(Duration::from_secs(10), async {
        loop {
            let event = next_event(reader, kinds[0]).await;
            if matches!(
                event["kind"].as_str(),
                Some(
                    INVOKE
                        | CANCEL
                        | "tool-gate.tool.invoke"
                        | "tool-gate.tool.cancel"
                        | "mag.run_started"
                        | REJECTED
                        | "mag.host.admitted"
                        | OUTCOME
                        | "mag.pong"
                        | "mag.error"
                        | "mag.run_result"
                        | "mag.run_failed"
                )
            ) {
                break event;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {kinds:?}"));
    assert!(
        kinds.contains(&event["kind"].as_str().unwrap()),
        "expected {kinds:?}, got {event:?}"
    );
    event
}

async fn expect(reader: &mut ProcessReader, kind: &str) -> Map<String, Value> {
    expect_one_of(reader, &[kind]).await
}

fn command(id: &str, occurrence: i32, constructor: &str, value: Value) -> Map<String, Value> {
    obj(json!({
        "kind": "mag.host.input", "id": id, "run_id": RUN, "session_id": SESSION_ID,
        "host_binding": "session-opening", "port": "person",
        "packet": { "occurrence": occurrence, "value": { "constructor": constructor, "value": value } },
    }))
}

fn begin(turn_id: &str, occurrence: i32, model: &str, effort: &str) -> Map<String, Value> {
    let missing = json!({"present": false, "value": ""});
    command(
        turn_id,
        occurrence,
        "Begin",
        json!({
            "turn_id": turn_id, "occurrence": occurrence,
            "selection": {"provider": PROVIDER, "model": model, "reasoning_effort": {"present": true, "value": effort}, "provider_options": {}},
            "messages": [{"content": format!("prompt for {turn_id}"), "submission_ids": [turn_id],
                "delivery_id": missing, "input_cause": missing, "authored_prompt": missing}],
        }),
    )
}

async fn check_hosted_model_stop_turn(b_tokens: Option<u64>, tool: bool) {
    let scratch = example_dir().join("../../tmp");
    std::fs::create_dir_all(&scratch).unwrap();
    let data = tempfile::tempdir_in(scratch).unwrap();
    let mut child = spawn_mag(data.path()).await;
    let (receipt_tx, receipt_rx) = tokio::sync::oneshot::channel();
    let mut receipt_tx = Some(receipt_tx);
    let (usage_tx, mut usage_rx) = tokio::sync::mpsc::unbounded_channel();
    let (settled_tx, mut settled_rx) = tokio::sync::mpsc::unbounded_channel();
    let (mut stdin, mut reader) =
        ProcessReader::new(regression_conversation_process::attach_with_routing(
            &mut child,
            "libs.compositors.openai-translator",
            Some(CONVERSATION_ID),
            |_| {},
            move |event| {
                let body = &event["body"];
                if body["kind"] == "conversation.fact.recorded"
                    && body["event"]["kind"] == "response_usage_recorded"
                {
                    usage_tx.send(body["event"].clone()).unwrap();
                }
                if body["kind"] == "conversation.fact.recorded"
                    && matches!(
                        body["event"]["kind"].as_str(),
                        Some("tool_result_recorded" | "tool_error_recorded")
                    )
                {
                    settled_tx.send(body["event"].clone()).unwrap();
                }
                if body["kind"] == "conversation.fact.recorded"
                    && body["event"]["kind"] == "turn_interrupted"
                    && body["event"]["turn_id"] == "turn-a"
                {
                    receipt_tx.take().unwrap().send(event.clone()).unwrap();
                    return false;
                }
                true
            },
        ));
    expect_ready(&mut reader).await;
    start_lead(&mut reader, &mut stdin, RUN).await;

    send_event(&mut stdin, begin("turn-a", 1, "model-a", "low")).await;
    let a = expect(&mut reader, INVOKE).await;
    assert_eq!(a["model"], "model-a");
    send_event(&mut stdin, begin("turn-b", 2, "model-b", "high")).await;

    let a_usage = json!({"kind": "completed_response", "total_tokens": 119});
    send_event(
        &mut stdin,
        obj(json!({
            "kind": "conversation.provider.event.reported", "event": "usage", "provider": PROVIDER,
            "request_id": a["request_id"], "latest_response_usage": a_usage,
        })),
    )
    .await;

    let gate =
        if tool {
            send_event(&mut stdin, completed(PROVIDER, a["request_id"].as_str().unwrap(), json!({
            "tool_calls": [{"id":"a-read", "name":"read_file", "args":{"path":"README.md"}}]
        }))).await;
            let invoke = expect(&mut reader, "tool-gate.tool.invoke").await;
            assert_eq!(invoke["name"], "read_file");
            Some(invoke["id"].as_str().unwrap().to_owned())
        } else {
            None
        };
    let cancel_kind = if tool {
        "tool-gate.tool.cancel"
    } else {
        CANCEL
    };
    // Control packets have their own occurrences; neither becomes B's report occurrence.
    let stop = json!({"turn_id": "turn-a", "reason": "stop-a"});
    send_event(&mut stdin, command("stop-a", 3, "Cancel", stop.clone())).await;
    let cancel = expect(&mut reader, cancel_kind).await;
    if let Some(id) = &gate {
        assert_eq!(cancel["id"].as_str(), Some(id.as_str()));
    } else {
        assert_eq!(cancel["request_id"], a["request_id"]);
        send_event(
            &mut stdin,
            obj(json!({
                "kind": "conversation.provider.event", "event": "interrupted", "provider": PROVIDER,
                "request_id": a["request_id"], "message": "interrupted by mock",
            })),
        )
        .await;
    }
    let outcome = expect(&mut reader, OUTCOME).await;
    assert_eq!(
        outcome["packet"],
        json!({"occurrence": 1,
        "value": {"constructor": "Cancelled", "value": {"reason": "stop-a"}}})
    );

    assert_eq!(outcome["port"], "turns");
    let receipt = timeout(Duration::from_secs(10), receipt_rx)
        .await
        .expect("interruption receipt produced")
        .expect("interruption receipt held by the test bus");
    assert_eq!(receipt["body"]["event"]["detail"]["reason"], "stop-a");
    assert_eq!(
        receipt["body"]["event"]["detail"]["completion"]["latest_response_usage"],
        a_usage
    );
    if let Some(id) = &gate {
        send_event(
            &mut stdin,
            obj(json!({"kind":"tool.result", "id":id, "output":"too late"})),
        )
        .await;
    }
    // The manager has committed A's interruption, but MAG has not received its
    // receipt. A pong, rather than a sleep, checks for premature dispatch of B.
    send_event(
        &mut stdin,
        obj(json!({"kind": "mag.ping", "id": "before-interruption-receipt"})),
    )
    .await;
    assert_eq!(
        expect(&mut reader, "mag.pong").await["in_reply_to"],
        "before-interruption-receipt"
    );
    send_from(
        &mut stdin,
        receipt["from"].as_str().unwrap(),
        receipt["body"].as_object().unwrap().clone(),
    )
    .await;

    let b = expect(&mut reader, INVOKE).await;
    assert_ne!(b["request_id"], a["request_id"]);
    assert_eq!(b["provider"], PROVIDER);
    assert_eq!(b["model"], "model-b");
    assert_eq!(b["reasoning_effort"], "high");
    send_event(&mut stdin, command("stale-stop-a", 4, "Cancel", stop)).await;
    let b_usage =
        b_tokens.map(|tokens| json!({"kind": "completed_response", "total_tokens": tokens}));
    let mut completion = obj(json!({
        "kind": "conversation.provider.event.reported", "event": "completed", "provider": PROVIDER,
        "request_id": b["request_id"], "text": "B finished", "finish_reason": "stop",
    }));
    if let Some(usage) = &b_usage {
        completion.insert("latest_response_usage".into(), usage.clone());
    }
    send_event(&mut stdin, completion).await;
    let outcome = expect(&mut reader, OUTCOME).await;
    assert_eq!(outcome["packet"]["occurrence"], 2);
    assert_eq!(outcome["packet"]["value"]["constructor"], "Settled");
    assert_eq!(outcome["packet"]["value"]["value"]["constructor"], "Ok");

    send_event(
        &mut stdin,
        obj(json!({"kind": "mag.ping", "id": "after-b"})),
    )
    .await;
    expect(&mut reader, "mag.pong").await;
    assert_eq!(outcome["packet"]["value"]["value"]["value"], "B finished");
    let turn_facts: Vec<_> = reader
        .facts
        .iter()
        .filter_map(|fact| {
            let kind = fact["kind"].as_str()?;
            kind.starts_with("turn_").then(|| {
                assert_eq!(fact["run_id"], RUN);
                (fact["turn_id"].as_str().unwrap(), kind)
            })
        })
        .collect();
    assert_eq!(
        turn_facts,
        [
            ("turn-a", "turn_started"),
            ("turn-a", "turn_interrupted"),
            ("turn-b", "turn_started"),
            ("turn-b", "turn_completed"),
        ]
    );
    if tool {
        let call = reader
            .facts
            .iter()
            .find(|f| {
                f["kind"] == "tool_call_completed"
                    && f["turn_id"] == "turn-a"
                    && f["call"]["tool_call_id"] == "a-read"
            })
            .unwrap();
        let settlements: Vec<_> = reader
            .facts
            .iter()
            .filter(|f| {
                matches!(
                    f["kind"].as_str(),
                    Some("tool_error_recorded" | "tool_result_recorded")
                )
            })
            .collect();
        assert_eq!(settlements.len(), 1, "{settlements:?}");
        let error = settlements[0];
        assert_eq!(error["exchange_id"], call["exchange_id"]);
        assert_eq!(error["turn_id"], "turn-a");
        assert_eq!(error["error"], "stop-a");
        assert_eq!(error["error_format"], "prefixed");
        let recorded = settled_rx
            .try_recv()
            .expect("manager committed the interrupted read");
        assert_eq!(recorded["event_id"], error["event_id"]);
        assert_eq!(recorded["exchange_id"], error["exchange_id"]);
        assert!(
            settled_rx.try_recv().is_err(),
            "duplicate committed settlement"
        );
    }
    // Manager measurements identify the invocation, not the actor's turn.
    let mut check_usage = |request: &Map<String, Value>, usage: &Value| {
        let fact = usage_rx
            .try_recv()
            .expect("manager recorded provider usage");
        assert_eq!(fact["conversation_id"], request["conversation_id"]);
        assert_eq!(fact["request_id"], request["request_id"]);
        assert_eq!(fact["provider"], PROVIDER);
        assert_eq!(fact["model"], request["model"]);
        assert_eq!(fact["latest_response_usage"], *usage);
    };
    check_usage(&a, &a_usage);
    if let Some(usage) = &b_usage {
        check_usage(&b, usage);
    }
    assert!(usage_rx.try_recv().is_err(), "unexpected usage receipt");
    let answer = reader
        .facts
        .iter()
        .find(|fact| {
            fact["kind"] == "message_completed"
                && fact["turn_id"] == "turn-b"
                && fact["model"] == "model-b"
        })
        .expect("queued turn completed its own assistant message");
    assert_eq!(
        answer["completion"].get("latest_response_usage"),
        b_usage.as_ref()
    );
    shutdown(stdin, child).await;
}

#[tokio::test]
async fn shipped_lead_kill_cancels_active_provider_before_terminal() {
    check_lead_teardown(false).await;
}

#[tokio::test]
async fn terminating_interrupt_cancels_active_tool_before_terminal() {
    check_lead_teardown(true).await;
}

async fn check_lead_teardown(terminate: bool) {
    let data = tempfile::tempdir_in(example_dir().join("../../tmp")).unwrap();
    let mut child = spawn_mag(data.path()).await;
    let (mut stdin, mut reader) = ProcessReader::new(regression_conversation_process::attach(
        &mut child,
        "libs.compositors.openai-translator",
        Some(CONVERSATION_ID),
    ));
    expect_ready(&mut reader).await;
    start_lead(&mut reader, &mut stdin, RUN).await;
    send_event(&mut stdin, begin("turn-a", 1, "model-a", "low")).await;
    let request = expect(&mut reader, INVOKE).await;
    let id = request["request_id"].as_str().unwrap();
    let late = if terminate {
        send_event(&mut stdin, completed(PROVIDER,id,json!({"tool_calls":[{"id":"read", "name":"read_file", "args":{"path":"README.md"}}]}))).await;
        let invoke = expect(&mut reader, "tool-gate.tool.invoke").await;
        send_event(
            &mut stdin,
            obj(json!({"kind":"mag.interrupt_run","run_id":RUN,"terminate":true})),
        )
        .await;
        assert_eq!(
            expect(&mut reader, "tool-gate.tool.cancel").await["id"],
            invoke["id"]
        );
        obj(json!({"kind":"tool.result","id":invoke["id"],"output":"too late"}))
    } else {
        send_event(&mut stdin, obj(json!({"kind":"mag.kill_run","run_id":RUN}))).await;
        assert_eq!(expect(&mut reader, CANCEL).await["request_id"], id);
        completed(PROVIDER, id, json!({"text":"too late"}))
    };
    let result = expect(&mut reader, "mag.run_result").await;
    assert_eq!(result["in_reply_to"], "execute");
    assert_eq!(result["run_id"], RUN);
    assert!(result["duration_ms"].as_u64().is_some());
    if terminate {
        assert_eq!(result["status"], "failed");
        assert_eq!(result["error"], "interrupted by user");
    } else {
        assert_eq!(result["status"], "killed");
        assert!(!result.contains_key("error"));
    }
    send_event(&mut stdin, obj(json!({"kind":"mag.kill_run","run_id":RUN}))).await;
    send_event(&mut stdin, late).await;
    send_event(
        &mut stdin,
        obj(json!({"kind":"mag.ping","id":"after-teardown"})),
    )
    .await;
    assert_eq!(
        expect(&mut reader, "mag.pong").await["in_reply_to"],
        "after-teardown"
    );
    shutdown(stdin, child).await;
}

#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
