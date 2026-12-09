//! The Rust run lifecycle over the real Lua work host, against the Lua
//! kernel: the same graph driven by the same bus replies puts the same events
//! on the bus.

use std::path::PathBuf;
use std::rc::Rc;

use serde_json::{json, Map, Value};

use crate::graph::kernel::Kernel;
use crate::graph::registry::Registry;
use crate::kernel::{ApplyOutcome, LuaHost, RunMetadata};
use crate::work_bridge::WorkBridge;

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

/// The calls the test makes, in the shape both runtimes answer.
trait Drive {
    fn lua(&self) -> &mlua::Lua;
    fn begin(&mut self, run_id: &str);
    fn start(&mut self, run_id: &str, program: &crate::DecodedProgram) -> ApplyOutcome;
    fn drain(&mut self) -> Vec<Map<String, Value>>;
    fn canonical(&mut self, from: &str, body: &Map<String, Value>);
    fn respond(&mut self, id: &str, result: &Value) -> Option<String>;
    fn completed(&mut self, run_id: &str) -> Option<Value>;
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

impl Drive for LuaHost {
    fn lua(&self) -> &mlua::Lua {
        &self.lua
    }

    fn begin(&mut self, run_id: &str) {
        assert!(self.begin_run_with_metadata(metadata(run_id)).unwrap().ok);
    }

    fn start(&mut self, run_id: &str, program: &crate::DecodedProgram) -> ApplyOutcome {
        self.start_bound_program(run_id, &program.initial, &program.operations, None)
            .unwrap()
    }

    fn drain(&mut self) -> Vec<Map<String, Value>> {
        self.drain_emits().unwrap()
    }

    fn canonical(&mut self, from: &str, body: &Map<String, Value>) {
        self.canonical_event(from, body).unwrap();
    }

    fn respond(&mut self, id: &str, result: &Value) -> Option<String> {
        self.bus_response(id, Some(result), None, None).unwrap()
    }

    fn completed(&mut self, run_id: &str) -> Option<Value> {
        self.take_run_complete(run_id)
            .unwrap()
            .and_then(|completion| completion.result)
    }
}

struct Rust {
    lua: mlua::Lua,
    kernel: Kernel<'static, WorkBridge>,
}

impl Drive for Rust {
    fn lua(&self) -> &mlua::Lua {
        &self.lua
    }

    fn begin(&mut self, run_id: &str) {
        assert!(self.kernel.begin_run_with_metadata(metadata(run_id)).ok);
    }

    fn start(&mut self, run_id: &str, program: &crate::DecodedProgram) -> ApplyOutcome {
        self.kernel
            .start_bound_program(run_id, &program.initial, &program.operations, None)
            .unwrap()
    }

    fn drain(&mut self) -> Vec<Map<String, Value>> {
        self.kernel.drain_emits().unwrap()
    }

    fn canonical(&mut self, from: &str, body: &Map<String, Value>) {
        self.kernel.canonical_event(from, body).unwrap();
    }

    fn respond(&mut self, id: &str, result: &Value) -> Option<String> {
        self.kernel
            .bus_response(id, Some(result), None, None)
            .unwrap()
    }

    fn completed(&mut self, run_id: &str) -> Option<Value> {
        self.kernel
            .take_run_complete(run_id)
            .and_then(|completion| completion.result)
    }
}

/// Drains until quiet, answering conversation commands as the canonical
/// conversation service would.
fn settle(drive: &mut dyn Drive) -> Vec<Map<String, Value>> {
    let mut out = Vec::new();
    loop {
        let batch = drive.drain();
        if batch.is_empty() {
            return out;
        }
        for body in batch {
            let output =
                crate::canonical_conversation::handle(drive.lua(), &body, "openai-provider");
            for event in output["events"].as_array().into_iter().flatten() {
                drive.canonical(
                    event["from"].as_str().unwrap(),
                    event["body"].as_object().unwrap(),
                );
            }
            out.push(body);
        }
    }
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
fn transcript(drive: &mut dyn Drive, program: &crate::DecodedProgram) -> (Vec<Value>, Value) {
    drive.begin("run-1");
    let started = drive.start("run-1", program);
    assert!(started.ok, "{:?}", started.error);
    let mut events = settle(drive);
    let call = invoke(&events, "mock-provider").to_owned();
    let calls = json!({"finish_reason": "tool_calls",
        "tool_calls": [{"id": "call-1", "name": "echo", "args": {"text": "hi"}}]});
    assert_eq!(drive.respond(&call, &calls).as_deref(), Some("run-1"));
    let round = settle(drive);
    let tool = invoke(&round, "echo").to_owned();
    events.extend(round);
    assert_eq!(drive.respond(&tool, &json!("hi")).as_deref(), Some("run-1"));
    let round = settle(drive);
    let call = invoke(&round, "mock-provider").to_owned();
    events.extend(round);
    let answer = json!({"finish_reason": "stop", "text": "done"});
    assert_eq!(drive.respond(&call, &answer).as_deref(), Some("run-1"));
    events.extend(settle(drive));
    let result = drive.completed("run-1").expect("the run completed");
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

#[test]
fn a_model_and_tool_round_trip_emits_what_the_lua_kernel_emits() {
    let mut lua = LuaHost::load_kernel(
        &manifest().join("lua/mag-kernel/init.lua"),
        &[manifest().join("../../lua")],
        concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-parity-lua").to_owned(),
        None,
    )
    .expect("the Lua kernel loads");
    crate::canonical_conversation::install(&lua.lua);
    let program = compile(lua.registry_contracts().unwrap());

    let bridge = WorkBridge::load(
        &manifest().join("lua/mag-kernel/work-host.lua"),
        &[manifest().join("../../lua")],
        concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-parity-rust").to_owned(),
        None,
    )
    .expect("the work host loads");
    let work_lua = bridge.lua().clone();
    crate::canonical_conversation::install(&work_lua);
    let registry: &'static Registry =
        Box::leak(Box::new(Registry::shipped().expect("the shipped registry")));
    let mut rust = Rust {
        lua: work_lua,
        kernel: Kernel::new(registry, bridge, Rc::new(|| 0), None),
    };

    let (expected, expected_result) = transcript(&mut lua, &program);
    let (actual, actual_result) = transcript(&mut rust, &program);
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
