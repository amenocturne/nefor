//! The mag program as a process: a result without actors, the cache of builds, and
//! tool calls that a graph makes itself. The test plays the tool gate.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::DuplexStream as ChildStdin;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::process::Child;

#[path = "support/example_nodes.rs"]
mod example_nodes;
fn gate_specs(_: &mlua::Lua) -> Vec<Value> {
    vec![
        json!({"name":"echo","owner":"fixture-tools","description":"Echo a slot",
        "parameters":{"type":"object","properties":{"slot":{"type":["integer","string"]}},"required":["slot"]}}),
    ]
}

#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
#[path = "support/regression_conversation_process.rs"]
mod regression_conversation_process;
#[path = "support/wire.rs"]
#[allow(dead_code)]
mod wire;
use tokio::time::timeout;

fn binary_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mag-plugin"))
}

/// The gate bus name threaded via `--tool-gate`, mirroring the example agent
/// composition (examples/nefor-agent/init.lua). Tool invocations must reach the wire as
/// `<GATE>.tool.invoke`, never a bare `tool.invoke`.
const GATE: &str = "tool-gate";
const SESSION_ID: &str = "acceptance-session";
const RUN_NAME: &str = "acceptance-run";

async fn spawn_mag(data_dir: &std::path::Path) -> Child {
    let mut cmd = tokio::process::Command::new(binary_path());
    cmd.arg("--nodes")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/nefor-agent/nodes/declarations.json"
        ))
        .arg("--tool-gate")
        .arg(GATE)
        .env("NEFOR_DATA_DIR", data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd.spawn().expect("spawn mag-plugin")
}

const READ_TIMEOUT: Duration = Duration::from_secs(30);

async fn read_line(reader: &mut (impl tokio::io::AsyncBufRead + Unpin), expecting: &str) -> String {
    let mut line = String::new();
    match timeout(READ_TIMEOUT, reader.read_line(&mut line)).await {
        Ok(Ok(0)) => panic!("mag stdout closed while expecting {expecting}"),
        Ok(Ok(_)) => line.trim_end().to_owned(),
        Ok(Err(e)) => panic!("read mag stdout while expecting {expecting}: {e}"),
        Err(_) => panic!("timed out waiting for mag output while expecting {expecting}"),
    }
}

/// Read one MAG output line: a message body, or the first `{"ready":true}`.
async fn read_outgoing(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
    expecting: &str,
) -> Map<String, Value> {
    serde_json::from_str(&read_line(reader, expecting).await).expect("parse output line")
}

async fn write_line(stdin: &mut (impl tokio::io::AsyncWrite + Unpin), line: &str) {
    stdin.write_all(line.as_bytes()).await.expect("write line");
    stdin.write_all(b"\n").await.expect("write newline");
    stdin.flush().await.expect("flush line");
}

/// Write one input line: `{"from": <sender>, "body": <message>}`.
async fn send_from(
    stdin: &mut (impl tokio::io::AsyncWrite + Unpin),
    from: &str,
    body: Map<String, Value>,
) {
    write_line(stdin, &wire::line(from, body)).await;
}

/// MAG's first line is `{"ready":true}`; nothing is sent back.
async fn expect_ready(reader: &mut (impl tokio::io::AsyncBufRead + Unpin)) {
    assert_eq!(
        Value::Object(read_outgoing(reader, "ready").await),
        json!({"ready": true})
    );
}

async fn send_event(stdin: &mut ChildStdin, body: Map<String, Value>) {
    let kind = body.get("kind").and_then(Value::as_str);
    let source = if kind == Some("mag.execute") {
        "custom-runner"
    } else if kind == Some("action.result") {
        "actions"
    } else {
        "engine"
    };
    send_from(stdin, source, body).await;
}

fn body_kind(body: &Map<String, Value>) -> Option<&str> {
    body.get("kind").and_then(Value::as_str)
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

/// A program without actors, whose result is an empty list.
fn actor_free_program() -> Value {
    let item = json!({"kind": "primitive", "name": "String"});
    let list = json!({"kind": "list", "item": item});
    let type_id = mag::json::concrete_type_from_json(&list)
        .unwrap()
        .stable_id();
    let result = json!({
        "type": list, "type_id": type_id.as_str(), "leaves": [],
        "through": [{"steps": [{"constructor": "EmptyList", "value": item}]}],
    });
    json!({
        "format": "nefor.mag", "version": 5,
        "program": {"actors": [], "messages": [], "routes": [], "nodes": [], "result": result},
    })
}

#[tokio::test]
async fn actor_free_result_has_an_output_arrival() {
    let scratch = tempfile::tempdir().expect("temp data dir");
    let mut child = spawn_mag(scratch.path()).await;
    let (mut stdin, mut reader) =
        regression_conversation_process::attach(&mut child, "table", None);
    expect_ready(&mut reader).await;
    send_event(
        &mut stdin,
        json!({
            "kind":"mag.execute", "id":"exec-empty", "run_id":RUN_NAME, "session_id":SESSION_ID,
            "artifact": actor_free_program(),
        })
        .as_object()
        .unwrap()
        .clone(),
    )
    .await;
    let mut arrival = None;
    loop {
        let event = read_outgoing(&mut reader, "actor-free completion").await;
        let body = &event;
        match body_kind(body) {
            Some("mag.error") => panic!("actor-free graph rejected: {body:?}"),
            Some("mag.arrival") => {
                assert_eq!(body["from"], "mag.result");
                assert!(arrival.replace(body["arrival_id"].clone()).is_none());
            }
            Some("mag.run_result") => {
                let arrival = arrival.expect("output arrival precedes the run result");
                assert_eq!(body["status"], "completed");
                assert_eq!(body["result"]["arrival_id"], arrival);
                assert_eq!(body["result"]["kind"], "out");
                assert_eq!(body["result"]["value"], json!([]));
                break;
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn project_build_process_restart_hit_and_cold_load_equivalence() {
    let project = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("mag.toml"), "version = 1\n").unwrap();
    let artifact = actor_free_program().to_string();
    std::fs::write(project.path().join("main.json"), artifact).unwrap();
    std::fs::write(
        project.path().join("main.mag"),
        "artifact(read_json(\"main.json\"))",
    )
    .unwrap();
    let mut previous = None;
    for status in ["miss", "hit"] {
        let data = tempfile::tempdir().unwrap();
        let mut child = spawn_mag(data.path()).await;
        let (mut stdin, mut reader) =
            regression_conversation_process::attach(&mut child, "table", None);
        expect_ready(&mut reader).await;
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
                if outgoing.get("in_reply_to").and_then(Value::as_str) == Some("project-build") {
                    break outgoing;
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
        Some("Unanswered"),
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
    let invalid_args = rejection == Some("Unanswered");
    if invalid_args {
        for (file, contents) in [
            ("first.json", "[]"),
            ("second.json", "7"),
            ("third.json", "null"),
        ] {
            std::fs::write(project.join(file), contents).unwrap();
        }
    }
    let mut child = spawn_mag(temp.path()).await;
    let (mut stdin, mut reader) =
        regression_conversation_process::attach(&mut child, "table", None);
    expect_ready(&mut reader).await;
    let object = |v: Value| v.as_object().expect("event object").clone();
    send_event(
        &mut stdin,
        object(json!({
            "kind": "mag.build", "id": "build-tools", "project_root": project,
            "cache_dir": temp.path().join("cache"), "entry": "batch.mag",
            "module_roots": [
            crate::mag_checkout::root().join("lib"), PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mag/lib"),
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/nefor-agent/mag/lib"),
        ],
        })),
    )
    .await;
    let loaded = loop {
        let outgoing = read_outgoing(&mut reader, "mag.loaded").await;
        let body = &outgoing;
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
            let body = &outgoing;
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
                    const INVALID_ARGUMENTS: &str =
                        "Tool arguments must be a JSON object; pass {} for a tool with no arguments.";
                    for (slot, id) in slots.iter().zip(["call-a", "call-b", "call-c"]) {
                        assert_eq!(
                            slot,
                            &json!({
                                "id": id, "name": tool,
                                "origin": {"constructor": "Standalone", "value": null},
                                "settlement": {"constructor": expected, "value": INVALID_ARGUMENTS},
                                "error": INVALID_ARGUMENTS
                            })
                        );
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
        let body = &outgoing;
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
        send_from(&mut stdin, result_source, reply).await;
        // Pong is an input-processing barrier: a premature handle/result would
        // appear before it, without relying on a timeout for absence.
        let ping = format!("after-slot-{slot}");
        send_event(&mut stdin, object(json!({"kind":"mag.ping", "id": ping}))).await;
        loop {
            let outgoing = read_outgoing(&mut reader, "batch result or pong").await;
            let body = &outgoing;
            match body_kind(body).expect("event kind") {
                "mag.diagnostic" if body["diagnostic"]["kind"] == "unused_tool_results" => {
                    panic!("terminal leaf consumes this batch: {body:?}");
                }
                "mag.run_complete" => {
                    assert_eq!(body["result"]["kind"], "out");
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
                    let slots = body["result"]["value"]["results"].as_array().unwrap();
                    assert_eq!(slots.len(), 3);
                    for (i, id) in ["call-a", "call-b", "call-c"].into_iter().enumerate() {
                        let (state, field, reply) = if empty_scope {
                            ("Failed", "error", "echo is outside the tool scope".into())
                        } else if i == 1 {
                            ("Failed", "error", "gate rejected slot 2".into())
                        } else {
                            ("Returned", "output", format!("reply-{}", i + 1))
                        };
                        assert_eq!(
                            slots[i],
                            json!({"id":id,"name":tool,"origin":{"constructor":"Standalone","value":null},"settlement":{"constructor":state,"value":ids[&(i as u64 + 1)]},field:reply})
                        );
                    }
                    return;
                }
                _ => {}
            }
        }
    }
    unreachable!("last reply must produce a result");
}
