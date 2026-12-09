//! The Rust run lifecycle over the real Lua work host, against the Lua
//! kernel: the same graph driven by the same bus replies puts the same events
//! on the bus.

use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::graph_runtime::GraphRuntime;
use crate::kernel::RunMetadata;
use crate::lua_kernel::LuaHost;
use crate::rust_runtime::RustRuntime;

const PROGRAM: &str = r#"import nefor.{AgentConfig, AgentError, AuthoredModel, Graph, ModelPorts, ResolvedModel, TextAnswer, ToolApprovalPolicy, Toolset, add_edges, compile_topology, disabled_compaction, edge, llm, no_reasoning_effort, output, round_edge, source, subgraph, tools, whole_input, whole_output}
import core.types.{Result}

let pick: fn(Unit) -> AuthoredModel = |_| => AuthoredModel.ResolvedModel(ResolvedModel {
  model: "mock-model", provider: "mock-provider", reasoning_effort: no_reasoning_effort, compaction_policy: disabled_compaction,
})
let scope = Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: ["echo"]}
let model = llm<_, String, TextAnswer>("model", pick, AgentConfig<Unit> {model: nil, system: "Answer briefly.", toolset: scope}, ModelPorts {options: false, completed: false, cancelled: false})
let executor = tools("execute", scope)
let execute = subgraph(executor, [whole_input("calls", executor)], [whole_output("results", executor)])
let task = source("task", "Say hi")
let result = output<Result<AgentError, TextAnswer>>("result")
compile_topology((|topology| => add_edges(topology, [
  edge(subgraph(task, [], [whole_output("out", task)]), "out", model, "prompt"),
  edge(model, "tool_calls", execute, "calls"),
  round_edge(execute, "results", model, "tool_results"),
  edge(model, "answer", subgraph(result, [whole_input("in", result)], []), "in"),
])) : fn(Graph) -> Graph)
"#;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn compile(contracts: Value) -> crate::DecodedProgram {
    let scratch = tempfile::tempdir().expect("scratch");
    std::fs::write(scratch.path().join("main.mag"), PROGRAM).expect("program");
    let artifact = mag::compile_file_with_inputs_and_module_roots_and_options_and_syntax(
        scratch.path(),
        "main.mag",
        json!({"factory_contracts": contracts}),
        &[
            manifest().join("../../mag/lib"),
            manifest().join("../../examples/nefor-agent/mag/lib"),
        ],
        mag::CompilerOptions::default(),
        mag::SyntaxMode::New,
    )
    .expect("the program compiles");
    crate::artifact_program(&artifact).expect("the artifact decodes")
}

fn metadata(run_id: &str) -> RunMetadata<'_> {
    RunMetadata {
        run_id,
        run_name: "parity",
        session_id: Some("session-1"),
        principal: None,
        conversation_id: None,
        model_snapshot: None,
        parent_run_id: None,
    }
}

/// Drains until quiet, answering conversation commands as the canonical
/// conversation service would.
fn settle(drive: &dyn GraphRuntime) -> Vec<Map<String, Value>> {
    let mut out = Vec::new();
    loop {
        let batch = drive.drain_emits().unwrap();
        if batch.is_empty() {
            return out;
        }
        for body in batch {
            let output =
                crate::canonical_conversation::handle(drive.work_lua(), &body, "openai-provider");
            for event in output["events"].as_array().into_iter().flatten() {
                drive
                    .canonical_event(
                        event["from"].as_str().unwrap(),
                        event["body"].as_object().unwrap(),
                    )
                    .unwrap();
            }
            out.push(body);
        }
    }
}

fn respond(drive: &dyn GraphRuntime, id: &str, result: &Value) -> Option<String> {
    drive.bus_response(id, Some(result), None, None).unwrap()
}

fn invoke<'a>(emits: &'a [Map<String, Value>], name: &str) -> &'a str {
    emits
        .iter()
        .find(|body| body["kind"] == "tool.invoke" && body["name"] == name)
        .and_then(|body| body["id"].as_str())
        .unwrap_or_else(|| panic!("no tool.invoke for {name}: {emits:#?}"))
}

/// Opaque ids (`nefor.opaque_id`) differ between any two runs.
fn mask_opaque(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, field) in fields.iter_mut() {
                if key == "cancel_group" && field.is_string() {
                    *field = json!("<opaque>");
                } else {
                    mask_opaque(field);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(mask_opaque),
        _ => {}
    }
}

/// The bus events of one run, with the clock readings and opaque ids taken
/// out.
fn transcript(drive: &dyn GraphRuntime, program: &crate::DecodedProgram) -> (Vec<Value>, Value) {
    assert!(drive.begin_run_with_metadata(metadata("run-1")).unwrap().ok);
    let started = drive
        .start_bound_program("run-1", &program.initial, &program.operations, None)
        .unwrap();
    assert!(started.ok, "{:?}", started.error);
    let mut events = settle(drive);
    let call = invoke(&events, "mock-provider").to_owned();
    let calls = json!({"finish_reason": "tool_calls",
        "tool_calls": [{"id": "call-1", "name": "echo", "args": {"text": "hi"}}]});
    assert_eq!(respond(drive, &call, &calls).as_deref(), Some("run-1"));
    let round = settle(drive);
    let tool = invoke(&round, "echo").to_owned();
    events.extend(round);
    assert_eq!(
        respond(drive, &tool, &json!("hi")).as_deref(),
        Some("run-1")
    );
    let round = settle(drive);
    let call = invoke(&round, "mock-provider").to_owned();
    events.extend(round);
    let answer = json!({"finish_reason": "stop", "text": "done"});
    assert_eq!(respond(drive, &call, &answer).as_deref(), Some("run-1"));
    events.extend(settle(drive));
    let result = drive
        .take_run_complete("run-1")
        .unwrap()
        .and_then(|completion| completion.result)
        .expect("the run completed");
    let events = events
        .into_iter()
        .map(|mut body| {
            body.remove("at_ms");
            body.remove("busy_ms");
            let mut body = Value::Object(body);
            mask_opaque(&mut body);
            body
        })
        .collect();
    (events, result)
}

fn load(runtime: Box<dyn GraphRuntime>) -> Box<dyn GraphRuntime> {
    crate::canonical_conversation::install(runtime.work_lua());
    runtime
}

#[test]
fn a_model_and_tool_round_trip_emits_what_the_lua_kernel_emits() {
    let trees = [manifest().join("../../lua")];
    let lua = load(Box::new(
        LuaHost::load_kernel(
            &manifest().join("lua/mag-kernel/init.lua"),
            &trees,
            concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-parity-lua").to_owned(),
            None,
        )
        .expect("the Lua kernel loads"),
    ));
    let rust = load(Box::new(
        RustRuntime::load(
            &manifest().join("lua/mag-kernel/work-host.lua"),
            &trees,
            concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-parity-rust").to_owned(),
            None,
        )
        .expect("the Rust runtime loads"),
    ));
    let program = compile(lua.registry_contracts().unwrap());

    let (expected, expected_result) = transcript(&*lua, &program);
    let (actual, actual_result) = transcript(&*rust, &program);
    assert_eq!(actual_result, expected_result);
    let differences: Vec<String> = (0..actual.len().max(expected.len()))
        .filter(|&index| actual.get(index) != expected.get(index))
        .map(|index| {
            format!(
                "event {index}\n  rust: {}\n  lua:  {}",
                actual.get(index).map_or("-".into(), Value::to_string),
                expected.get(index).map_or("-".into(), Value::to_string)
            )
        })
        .collect();
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}
