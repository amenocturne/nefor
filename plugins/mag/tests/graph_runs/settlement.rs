//! Tool-batch settlement through the shipped runtime, ported from the Lua
//! kernel's `multi_run_test.lua`: a reused provider call id stays with its
//! own run, a killed run reports the slots it already got, feedback that
//! rejects a returned batch disposes it, an interrupted feedback batch is not
//! a disposition, and a wrapped terminal never echoes the live tool body.
//! The program is hand-built: one model node, optionally feeding a run-tool
//! executor.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::graph::semantic;
use crate::kernel::{RunMetadata, TeardownReason};
use crate::rust_runtime::RustRuntime;

type Body = Map<String, Value>;

/// Everything the runtime emitted, with each conversation event answered by
/// the canonical conversation owner before the next drain.
fn drain_canonical(host: &RustRuntime) -> Result<Vec<Body>, crate::error::MagError> {
    let mut out = Vec::new();
    loop {
        let batch = host.drain_emits()?;
        if batch.is_empty() {
            break;
        }
        for body in batch {
            let output =
                crate::canonical_conversation::handle(host.work_lua(), &body, "openai-provider");
            for event in output["events"].as_array().unwrap() {
                host.canonical_event(
                    event["from"].as_str().unwrap(),
                    event["body"].as_object().unwrap(),
                )?;
            }
            out.push(body);
        }
    }
    Ok(out)
}

struct Host {
    runtime: RustRuntime,
    sessions: tempfile::TempDir,
}

fn host() -> Host {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let sessions = tempfile::tempdir().unwrap();
    let root = sessions.path().display().to_string();
    let runtime = RustRuntime::load(
        &crate::work_host(),
        &[manifest.join("../../lua")],
        root.clone(),
        Some(root),
    )
    .expect("the shipped runtime loads");
    crate::canonical_conversation::install(runtime.work_lua());
    Host { runtime, sessions }
}

fn id(descriptor: &Value) -> String {
    semantic::id(descriptor).unwrap()
}

fn named(name: &str) -> Value {
    json!({"kind": "named", "name": name, "arguments": []})
}

fn port(actor: &str, wire: &str, descriptor: &Value) -> Value {
    json!({"endpoint": {"constructor": "ActorEndpoint", "value": {"id": actor}},
        "type": descriptor, "type_id": id(descriptor), "wire": wire})
}

/// A model answering a user turn, its result the run's result; with tools,
/// its tool calls go to a run-tool executor.
fn program(with_tools: bool) -> Value {
    let provider_input = named("nefor.contracts.ProviderInput");
    let text_answer = named("nefor.contracts.TextAnswer");
    let agent_error = named("nefor.contracts.AgentError");
    let tool_calls = named("nefor.wire.ToolCalls");
    let result_type = json!({"kind": "adt", "name": "core.types.Result",
        "arguments": [agent_error, text_answer], "constructors": [
            {"name": "Error", "payload": agent_error}, {"name": "Ok", "payload": text_answer}]});
    let input = port("agent", "generic-provider.ProviderOut", &provider_input);
    let result = port("agent", "nefor.agent.Result", &result_type);
    let turn = json!({"messages": [{"role": "user", "content": "hi"}]});
    let mut graph = json!({
        "actors": [{
            "id": "agent", "factory": "llm", "type_arguments": [result_type],
            "params": {"tool_approval_policy": {"constructor": "Default"},
                "compaction_policy": {"constructor": "Disabled"}, "model": "m",
                "provider": "prov", "system": "answer", "output_type": "text-answer-id",
                "error_type": "agent-error-id", "provider_error_type": "provider-error-id"},
            "evidence": {"version": 2, "identity": "nefor.factory.llm",
                "arguments": [result_type], "input": provider_input, "output": result_type},
            "input": input,
            "outputs": [port("agent", "generic-tool.ToolCalls", &tool_calls), result],
        }],
        "routes": [],
        "messages": [{"to": input, "transforms": [], "semantic_type": provider_input,
            "semantic_type_id": id(&provider_input), "content": {
                "kind": "generic-provider.ProviderOut", "value": turn,
                "semantic_value": turn, "messages": turn["messages"]}}],
        "kills": [],
        "nodes": [{"path": ["agent"], "members": ["agent"]}],
        "result": {"from": {"type": result_type, "type_id": id(&result_type),
            "leaves": [{"port": result, "steps": []}], "through": []}},
    });
    if with_tools {
        let handle = named("nefor.wire.ToolHandle");
        let tool_input = port("executor", "generic-tool.ToolCalls", &tool_calls);
        graph["actors"].as_array_mut().unwrap().push(json!({
            "id": "executor", "factory": "run-tool", "type_arguments": [],
            "evidence": {"version": 2, "identity": "nefor.factory.run-tool", "arguments": [],
                "input": tool_calls, "output": handle},
            "params": {"tools": ["read"], "tool_approval_policy": {"constructor": "Default"}},
            "input": tool_input,
            "outputs": [port("executor", "generic-tool.ToolHandle", &handle)],
        }));
        let calls = graph["actors"][0]["outputs"][0].clone();
        graph["routes"] =
            json!([{"id": "calls", "from": calls, "to": tool_input, "transforms": []}]);
        graph["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"path": ["executor"], "members": ["executor"]}));
    }
    graph
}

fn begin(host: &RustRuntime, run_id: &str, session_id: &str) {
    let begun = host
        .begin_run_with_metadata(RunMetadata {
            run_id,
            run_name: run_id,
            session_id: Some(session_id),
            principal: None,
            conversation_id: None,
            model_snapshot: None,
            parent_run_id: None,
        })
        .unwrap();
    assert!(begun.ok, "{run_id} begins: {:?}", begun.error);
}

/// Begins and starts `graph`; returns what the start emitted.
fn launch(host: &RustRuntime, run_id: &str, graph: &Value) -> Vec<Body> {
    begin(host, run_id, "s2");
    let started = host.start(run_id, graph).unwrap();
    assert!(started.ok, "{run_id} starts: {:?}", started.error);
    drain_canonical(host).unwrap()
}

fn by_kind<'a>(bodies: &'a [Body], kind: &str) -> Vec<&'a Body> {
    bodies.iter().filter(|body| body["kind"] == kind).collect()
}

/// The single tool.invoke among `bodies`.
fn the_invoke(bodies: &[Body], label: &str) -> Body {
    let invokes = by_kind(bodies, "tool.invoke");
    assert_eq!(invokes.len(), 1, "{label}: exactly one invoke on the wire");
    invokes[0].clone()
}

fn reply(host: &RustRuntime, id: &Value, result: Value) -> Option<String> {
    host.bus_response(id.as_str().unwrap(), Some(&result), None, None)
        .unwrap()
}

fn tool_calls(ids: &[&str]) -> Value {
    let calls: Vec<Value> = ids
        .iter()
        .map(|id| json!({"id": id, "name": "read", "args": {}}))
        .collect();
    json!({"tool_calls": calls})
}

#[test]
fn a_reused_provider_call_id_settles_only_its_own_run() {
    let host = host();
    let host = &host.runtime;
    let mut pending = Vec::new();
    for run_id in ["tool-A", "tool-B"] {
        let model = the_invoke(&launch(host, run_id, &program(true)), run_id);
        assert_eq!(
            model["args"]["conversation_id"],
            format!("s2/{run_id}/turns/{run_id}/actors/agent"),
            "a model's conversation defaults under its run's"
        );
        let calls = json!({"tool_calls": [{"id": "reused-id", "name": "read",
            "args": {"path": run_id}}]});
        assert_eq!(reply(host, &model["id"], calls).as_deref(), Some(run_id));
        let events = drain_canonical(host).unwrap();
        let invoke = the_invoke(&events, "tool invocation");
        let slot = &invoke["invocation"]["tool_slot"];
        assert_eq!(invoke["id"], invoke["invocation"]["capability_id"]);
        assert_eq!(invoke["invocation"]["actor_id"], "executor");
        assert_eq!(invoke["invocation"]["run_id"], run_id);
        let firing = events
            .iter()
            .find(|event| {
                event["kind"] == "mag.firing"
                    && event["run_id"] == run_id
                    && event["firing_id"] == slot["firing_id"]
            })
            .expect("the executor's firing")
            .clone();
        assert_eq!(firing["id"], "executor");
        let arrival = events
            .iter()
            .find(|event| {
                event["kind"] == "mag.arrival"
                    && event["run_id"] == run_id
                    && event["arrival_id"] == firing["arrivals"][0]["arrival_id"]
            })
            .expect("the firing's input arrival");
        let reference = arrival["control_metadata"]["tool_result_refs"][0].clone();
        assert_eq!(reference["index"], slot["index"]);
        assert_eq!(
            reference["conversation_id"], model["args"]["conversation_id"],
            "the provider's actual conversation"
        );
        assert_eq!(reference["tool_call_id"], "reused-id");
        pending.push((run_id, invoke, firing, reference));
    }
    assert_ne!(
        pending[0].3["conversation_id"],
        pending[1].3["conversation_id"]
    );
    assert_ne!(pending[0].1["id"], pending[1].1["id"]);

    for (run_id, invoke, firing, reference) in pending.iter().rev() {
        // Private transport and model ids are not the open public request id.
        for unrelated in [json!("gate-private"), reference["tool_call_id"].clone()] {
            assert_eq!(reply(host, &unrelated, json!("wrong body")), None);
        }
        assert!(by_kind(&drain_canonical(host).unwrap(), "mag.arrival").is_empty());
        assert_eq!(
            reply(host, &invoke["id"], json!(run_id)).as_deref(),
            Some(*run_id)
        );
        let emitted = drain_canonical(host).unwrap();
        let outputs: Vec<&Body> = by_kind(&emitted, "mag.arrival")
            .into_iter()
            .filter(|event| event["wire"] == "generic-tool.ToolHandle")
            .collect();
        let [output] = outputs.as_slice() else {
            panic!("one ToolHandle arrival: {emitted:#?}");
        };
        assert_eq!(output["run_id"], *run_id);
        assert_eq!(output["from"], firing["id"]);
        assert_eq!(output["control_metadata"]["firing_id"], firing["firing_id"]);
        let observed = &output["value"];
        assert_eq!(observed["kind"], "tool_result_status");
        assert_eq!(
            observed["value"]["results"][0]["id"],
            reference["tool_call_id"]
        );
        assert!(
            observed["value"]["results"][0].get("output").is_none(),
            "the observer never holds the live body"
        );
        host.end_run(run_id, TeardownReason::Killed).unwrap();
        drain_canonical(host).unwrap();
    }
}

#[test]
fn ending_a_run_reports_the_slots_a_partial_batch_already_got() {
    let host = host();
    let host = &host.runtime;
    let run_id = "partial-on-kill";
    let model = the_invoke(&launch(host, run_id, &program(true)), run_id);
    assert_eq!(
        reply(host, &model["id"], tool_calls(&["first", "second"])).as_deref(),
        Some(run_id)
    );
    let emitted = drain_canonical(host).unwrap();
    let requests = by_kind(&emitted, "tool.invoke");
    let [first, second] = requests.as_slice() else {
        panic!("two tool invokes: {emitted:#?}");
    };
    assert_eq!(first["invocation"]["tool_slot"]["index"], 1);
    assert_eq!(
        host.bus_response_with_tool_artifact(
            first["id"].as_str().unwrap(),
            Some(&json!("summary, not file bytes")),
            None,
            None,
            Some("/fixture/full-output.txt"),
        )
        .unwrap()
        .as_deref(),
        Some(run_id)
    );
    assert!(
        by_kind(&drain_canonical(host).unwrap(), "mag.diagnostic").is_empty(),
        "one slot does not finalize the batch"
    );
    assert!(host.end_run(run_id, TeardownReason::Killed).unwrap());
    let terminal = drain_canonical(host).unwrap();
    let diagnostic = by_kind(&terminal, "mag.diagnostic")[0];
    assert_eq!(diagnostic["from"], "executor");
    let record = &diagnostic["diagnostic"];
    assert_eq!(record["reason"], "incomplete_batch_killed");
    assert_eq!(
        record["firing_id"],
        first["invocation"]["tool_slot"]["firing_id"]
    );
    let slots = record["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0]["index"], 1);
    assert_eq!(slots[0]["id"], "first");
    assert_eq!(slots[0]["path"], "/fixture/full-output.txt");
    assert!(slots[0].get("output").is_none());
    assert_eq!(by_kind(&terminal, "tool.cancel")[0]["id"], second["id"]);
    assert_eq!(reply(host, &second["id"], json!("late")), None);
}

/// The tools program with a tool-result node feeding the executor's
/// handles back to the model; `mismatch` drops the model's calls route so a
/// different batch can be applied by delta.
fn feedback_graph(mismatch: bool) -> Value {
    let mut graph = program(true);
    let model_input = graph["actors"][0]["input"].clone();
    let handle = graph["actors"][1]["outputs"][0].clone();
    let input = port(
        "feedback",
        handle["wire"].as_str().unwrap(),
        &handle["type"],
    );
    let output = port(
        "feedback",
        model_input["wire"].as_str().unwrap(),
        &model_input["type"],
    );
    graph["actors"].as_array_mut().unwrap().push(json!({
        "id": "feedback", "factory": "tool-result", "type_arguments": [], "params": {},
        "evidence": {"version": 2, "identity": "nefor.factory.tool-result", "arguments": [],
            "input": input["type"], "output": output["type"]},
        "input": input, "outputs": [output]}));
    graph["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path": ["feedback"], "members": ["feedback"]}));
    let routes = graph["routes"].as_array_mut().unwrap();
    routes.push(json!({"id": "handle", "from": handle, "to": input, "transforms": []}));
    routes.push(json!({"id": "feedback", "from": output, "to": model_input, "transforms": []}));
    if mismatch {
        routes.remove(0);
    }
    graph
}

/// Starts the feedback program and answers the model with calls "same" and
/// "expected"; with `mismatch`, a batch of "same" and "returned" reaches the
/// executor by delta instead. Returns the model invoke and the two tool
/// invokes.
fn feedback_run(host: &RustRuntime, run_id: &str, mismatch: bool) -> (Body, Vec<Body>) {
    let graph = feedback_graph(mismatch);
    let model = the_invoke(&launch(host, run_id, &graph), run_id);
    assert_eq!(
        reply(host, &model["id"], tool_calls(&["same", "expected"])).as_deref(),
        Some(run_id)
    );
    let mut requests: Vec<Body> = by_kind(&drain_canonical(host).unwrap(), "tool.invoke")
        .into_iter()
        .cloned()
        .collect();
    if mismatch {
        let input = &graph["actors"][1]["input"];
        let value = json!({"calls": [{"id": "same", "name": "read", "args": {}},
            {"id": "returned", "name": "read", "args": {}}]});
        let mut types = Map::new();
        types.insert(
            input["type_id"].as_str().unwrap().to_owned(),
            input["type"].clone(),
        );
        let added = host
            .apply(
                run_id,
                &json!({"types": types, "actors": [], "routes": [], "kills": [], "nodes": [],
                "messages": [{"to": input, "transforms": [], "semantic_type": input["type"],
                    "semantic_type_id": input["type_id"],
                    "content": {"kind": input["wire"], "value": value, "semantic_value": value}}]}),
            )
            .unwrap();
        assert!(added.ok, "{:?}", added.error);
        requests = by_kind(&drain_canonical(host).unwrap(), "tool.invoke")
            .into_iter()
            .cloned()
            .collect();
    }
    assert_eq!(requests.len(), 2);
    assert_eq!(
        reply(host, &requests[1]["id"], json!("raw second slot")).as_deref(),
        Some(run_id)
    );
    assert!(by_kind(&drain_canonical(host).unwrap(), "mag.diagnostic").is_empty());
    (model, requests)
}

#[test]
fn feedback_that_rejects_a_returned_batch_disposes_it() {
    let fixture = host();
    let host = &fixture.runtime;
    let run_id = "feedback-rejected";
    let (_, requests) = feedback_run(host, run_id, true);
    assert_eq!(
        host.bus_response_with_tool_artifact(
            requests[0]["id"].as_str().unwrap(),
            Some(&json!("preview only")),
            None,
            None,
            Some("producer/full.txt"),
        )
        .unwrap()
        .as_deref(),
        Some(run_id)
    );
    let rejected = drain_canonical(host).unwrap();
    assert!(by_kind(&rejected, "tool.invoke").is_empty());
    for event in by_kind(&rejected, "conversation.fact.recorded") {
        let kind = &event["event"]["kind"];
        assert!(kind != "tool_result_recorded" && kind != "tool_error_recorded");
    }
    let unused: Vec<&Body> = by_kind(&rejected, "mag.diagnostic")
        .into_iter()
        .filter(|event| event["diagnostic"]["kind"] == "unused_tool_results")
        .collect();
    assert_eq!(
        unused.len(),
        1,
        "explicit pre-append rejection disposes the fully returned batch"
    );
    assert_eq!(unused[0]["from"], "executor");
    let record = &unused[0]["diagnostic"];
    assert_eq!(
        record["firing_id"],
        requests[0]["invocation"]["tool_slot"]["firing_id"]
    );
    assert_eq!(record["reason"], "feedback_rejected");
    let slots = record["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[0]["path"], "producer/full.txt");
    assert_eq!(slots[1]["index"], 2);
    assert_eq!(
        slots[1]["id"], "returned",
        "the disposition names the executor's slot, not the expected call"
    );
    let path = fixture
        .sessions
        .path()
        .join("s2/mag/runs/feedback-rejected/tool-results/firing%3a2-2.txt");
    assert_eq!(slots[1]["path"], path.display().to_string());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "raw second slot");
    assert!(slots[1].get("output").is_none());
    assert_eq!(reply(host, &requests[1]["id"], json!("duplicate")), None);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "raw second slot",
        "a late reply cannot replace the file"
    );
}

#[test]
fn interrupting_a_feedback_batch_is_not_a_disposition() {
    let fixture = host();
    let host = &fixture.runtime;
    let run_id = "feedback-ambiguous";
    let (model, requests) = feedback_run(host, run_id, false);
    host.interrupt_run(run_id, "interrupted by user").unwrap();
    let continued = drain_canonical(host).unwrap();
    let prepared = by_kind(&continued, "mag.arrival")
        .into_iter()
        .find(|event| event["from"] == "feedback")
        .expect("the prepared feedback arrival");
    let refs = prepared["control_metadata"]["tool_result_refs"]
        .as_array()
        .unwrap();
    assert_eq!(refs.len(), 2);
    assert_eq!(
        refs[1]["index"],
        requests[1]["invocation"]["tool_slot"]["index"]
    );
    assert_eq!(refs[1]["conversation_id"], model["args"]["conversation_id"]);
    assert_eq!(refs[1]["tool_call_id"], "expected");
    assert!(
        by_kind(&continued, "mag.diagnostic").is_empty(),
        "a tool interrupt is not a disposition"
    );
    let continuation = the_invoke(&continued, "interrupted tool continuation");
    assert_eq!(
        reply(host, &requests[0]["id"], json!("late tool reply")),
        None
    );
    assert_eq!(
        host.bus_response(
            continuation["id"].as_str().unwrap(),
            None,
            Some("ambiguous provider failure"),
            None
        )
        .unwrap()
        .as_deref(),
        Some(run_id)
    );
    assert!(
        by_kind(&drain_canonical(host).unwrap(), "mag.diagnostic").is_empty(),
        "a failure after the append is not a disposition"
    );
    assert!(!fixture
        .sessions
        .path()
        .join("s2/mag/runs/feedback-ambiguous/tool-results")
        .exists());
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn a_wrapped_terminal_never_echoes_the_live_tool_body() {
    let fixture = host();
    let host = &fixture.runtime;
    let run_id = "wrapped-terminal";
    let mut graph = program(true);
    let handle = graph["actors"][1]["outputs"][0].clone();
    let wrapped = json!({"kind": "adt", "name": "fixture.WrappedHandle", "arguments": [],
        "constructors": [{"name": "Wrapped", "payload": handle["type"]}]});
    graph["result"] = json!({"from": {"type": wrapped, "type_id": id(&wrapped),
        "leaves": [{"port": handle, "steps": [{"constructor": "Pack", "value": {
            "owner": wrapped, "constructor": "Wrapped", "payload": handle["type"]}}]}],
        "through": []}});
    let model = the_invoke(&launch(host, run_id, &graph), run_id);
    assert_eq!(
        reply(host, &model["id"], tool_calls(&["wrapped-slot"])).as_deref(),
        Some(run_id)
    );
    let tool = the_invoke(&drain_canonical(host).unwrap(), run_id);
    let body = "terminal full body · café\nsecond line";
    assert_eq!(
        reply(host, &tool["id"], json!(body)).as_deref(),
        Some(run_id)
    );
    let events = drain_canonical(host).unwrap();
    let arrivals = by_kind(&events, "mag.arrival");
    let [source, terminal] = arrivals.as_slice() else {
        panic!("two arrivals: {events:#?}");
    };
    let complete = by_kind(&events, "mag.run_complete")[0];
    let live = host
        .take_run_complete(run_id)
        .unwrap()
        .expect("a completion");
    assert_eq!(source["from"], "executor");
    assert_eq!(terminal["from"], "mag.result");
    let seq = |event: &Body| event["observation_seq"].as_u64().unwrap();
    assert!(seq(source) < seq(terminal) && seq(terminal) < seq(complete));
    let result = live.result.expect("a result");
    assert_eq!(result["arrival_id"], terminal["arrival_id"]);
    assert_eq!(
        result["semantic_type_id"],
        graph["result"]["from"]["type_id"]
    );
    assert_eq!(result["constructor_id"], terminal["constructor_id"]);
    assert_eq!(result["value"]["constructor"], "Wrapped");
    assert_eq!(result["value"]["value"]["results"][0]["output"], body);
    let output_path = live.output_path.expect("a persisted output");
    assert_eq!(complete["output_path"], output_path);
    let source_file = format!(
        "@{}.output",
        source["arrival_id"].as_str().unwrap().replace(':', "-")
    );
    let directory = Path::new(&output_path).parent().unwrap();
    assert_eq!(
        read_json(&directory.join(source_file))["value"]["results"][0]["output"],
        body
    );
    assert_eq!(
        read_json(Path::new(&output_path))["value"]["value"]["results"][0]["output"],
        body
    );
    for event in &events {
        let encoded = serde_json::to_string(event).unwrap();
        assert!(
            !encoded.contains("terminal full body"),
            "{} echoed the live tool body",
            event["kind"]
        );
    }
    assert_eq!(source["value"]["kind"], "tool_result_status");
    for projected in [&terminal["value"], &complete["result"]] {
        assert_eq!(projected["kind"], "tool_result_status");
        assert_eq!(projected["value"]["constructor"], "Wrapped");
        assert_eq!(
            projected["value"]["value"]["results"][0]["id"],
            "wrapped-slot"
        );
        assert_eq!(projected["value"]["value"]["results"][0]["status"], "ok");
    }
}
