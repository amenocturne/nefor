#[path = "../src/bridge.rs"]
mod bridge;
#[path = "../src/error.rs"]
mod error;
#[path = "../src/graph/mod.rs"]
mod graph;
#[path = "../src/rust_runtime.rs"]
mod rust_runtime;
// The runtime is the graph runtime and bridge consumer, as in the plugin binary.
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/runtime.rs"));

#[path = "support/config_lua.rs"]
mod config_lua;
mod kernel {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/kernel.rs"));
}
mod runtime_tests {
    use crate::kernel::{ExecutionModelSnapshot, RunMetadata};
    #[test]
    fn worker_and_lead_firings_carry_their_compaction_policy() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let host = crate::rust_runtime::RustRuntime::new(Box::leak(Box::new(
            crate::graph::registry::Registry::example().unwrap(),
        )))
        .unwrap();
        let lua = crate::config_lua::harness();
        let snapshot_source="local profiles={}; for _,name in ipairs({'current','fast','efficient','standard','deep'}) do profiles[name]={provider='chatgpt',model='gpt-test',compaction_policy={soft_percent=60,step_percent=10,hard_percent=90}} end; return {provider='chatgpt',model='gpt-test',compaction_policy={kind='Disabled'},profiles=profiles}";
        let snapshot: mlua::Table = lua.load(snapshot_source).eval().unwrap();
        lua.globals().set("source_snapshot", snapshot).unwrap();
        let encoded: String = lua.load("local copy,err=require('nefor.model_snapshot').copy(source_snapshot); assert(copy,err); assert(copy.compaction_policy.kind=='Disabled'); for _,name in ipairs({'current','fast','efficient','standard','deep'}) do local p=copy.profiles[name].compaction_policy; assert(p.soft_percent==60 and p.step_percent==10 and p.hard_percent==90); assert(p~=source_snapshot.profiles[name].compaction_policy) end; return nefor.json.encode(copy)").eval().unwrap();
        let snapshot = serde_json::from_str::<ExecutionModelSnapshot>(&encoded)
            .unwrap()
            .validate()
            .unwrap();
        assert!(snapshot.compaction_policy == serde_json::json!({"kind":"Disabled"}));
        let module_root = root.join("../../examples/nefor-agent/mag/lib");
        let source = r#"import nefor.{>>>, AgentConfig, AuthoredModel, Node, TextAnswer, ToolApprovalPolicy, Toolset, agent, compile_graph, model_profile, sequence, source}
let resolve: fn(String) -> AuthoredModel = |profile| => AuthoredModel.ModelProfile(model_profile(profile))
let workers = map(|profile| => agent<String, String, TextAnswer>(profile, resolve, AgentConfig<String> {model:profile,system:"consumer regression",toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: []}}), ["current","fast","efficient","standard","deep"])
compile_graph(source("task", "begin") >>> sequence(workers))"#;
        let source = format!("import core.types.{{}}\n{source}");
        let roots = [
            crate::mag_checkout::root().join("lib"),
            root.join("../../mag/lib"),
            module_root,
        ];
        let compile = |source: &str| {
            let artifact = mag::compile(
                mag::CompileRequest {
                    source,
                    source_dir: &root,
                    inputs: serde_json::json!({"factory_contracts":host.registry_contracts().unwrap()}),
                    module_roots: &roots,
                    options: mag::CompilerOptions::default(),
                },
                None,
            )
            .unwrap();
            crate::artifact_program(&artifact).unwrap()
        };
        let workers = compile(&source);
        let leads = compile(
            r#"import core.map as maps
import nefor.actors as actors
import nefor.artifact as artifacts
import nefor.contracts as contracts
import nefor.graph as graph
import nefor.graph.named as named
import nefor.llm as llm
import nefor.tools as tools
import nefor.turn as turn

let scope = contracts.Toolset {policy: contracts.ToolApprovalPolicy.Default, tools: []}
let resolve: fn(String) -> actors.AuthoredModel = |name| => actors.AuthoredModel.ModelProfile(actors.model_profile(name))
let absent = contracts.no_identifier()
let prompt = turn.PromptMessage {content: "begin", submission_ids: [], delivery_id: absent, input_cause: absent, authored_prompt: absent}
let selection = turn.GenerationSelection {provider: "chatgpt", model: "gpt-test", reasoning_effort: absent, provider_options: maps.empty<String, JsonValue>()}
let result = graph.output<(Int, turn.TurnReport<llm.ModelAnswer>)>("result")
let reports = named.subgraph(result, [named.whole_input("packet", result)], [])
let branch: fn(String) -> List<graph.Edge> = |profile| => {
  let settings = actors.resolve_agent_spec(resolve, actors.AgentConfig<String> {model: profile, system: "root regression", toolset: scope})
  let start = graph.source(str(profile, "-start"), turn.TurnStart {occurrence: 1, turn_id: profile, messages: [prompt], selection: selection})
  let entry = named.subgraph(start, [], [named.whole_output("start", start)])
  let model = llm.live_text_model_in_root(profile, settings)
  let executor = tools.tools(str(profile, "-tools"), scope)
  let calls = named.subgraph(executor, [named.whole_input("calls", executor)], [named.whole_output("results", executor)])
  [named.edge(entry, "start", model, "begin"), named.edge(model, "tool_calls", calls, "calls"),
   llm.round_edge(calls, "results", model, "tool_results"), named.edge(model, "report", reports, "packet")]
}
let edges = flat_map(branch, ["current", "fast", "efficient", "standard", "deep"])
artifacts.compile(|g| => graph.add_edges(g, edges))"#,
        );
        lua.globals()
            .set(
                "example",
                root.join("../../examples/nefor-agent")
                    .display()
                    .to_string(),
            )
            .unwrap();
        let check: mlua::Function = lua.load(r#"
            package.path = example .. '/?.lua;' .. example .. '/?/init.lua;' .. package.path
            local input = require('nodes.turn.firing')
            local stock = require('nodes.model_turn')
            return function(encoded, root)
              local fire = nefor.json.decode(encoded)
              local settings = assert(input.settings(fire))
              assert(fire.params.root_conversation == root)
              if root then
                assert(fire.input.constructor == 'Begin')
                assert(fire.params.model_profile.value == fire.input.value.turn_id)
              end
              assert(settings.is_session == root)
              local p = settings.compaction_policy
              if root then
                assert(settings.conversation_id == 'root' and p.kind == 'Disabled')
              else
                assert(p.kind == 'Thresholds' and p.soft_percent == 60 and p.step_percent == 10 and p.hard_percent == 90)
                local rows = {}
                local receive = stock.new(function(body) rows[#rows + 1] = body end, {})
                receive(fire)
                local writes = #rows
                assert(writes > 0)
                local writer = require('libs.conversation-manager.service').new():writer()
                for i = 1, writes do
                  assert(#rows == writes, 'preparation before the last receipt')
                  local _, err, duplicate, event = writer:append(assert(rows[i].fact))
                  assert(not err and not duplicate and event, err and err.code)
                  receive { kind = 'conversation.fact.recorded', event = event }
                end
                assert(rows[writes + 1].kind == 'conversation.compaction.prepare.request')
              end
            end
        "#).eval().unwrap();
        let inbox: mlua::Function = lua
            .load(
                r#"
            local reply
            local function publish(done)
              assert(not reply and done.kind == 'graph.node.done')
              reply = done
            end
            local project = require('nodes.adapter').new(publish, require('nodes.tool_outputs').new())
            local receive = require('nodes.nudges').new(publish)
            return function(encoded)
              reply = nil
              local body = nefor.json.decode(encoded)
              project(body)
              receive(body)
              assert(reply and not reply.error, reply and reply.error)
              return nefor.json.encode(reply)
            end
        "#,
            )
            .eval()
            .unwrap();
        let check_firings = |root: bool| {
            let mut nodes = std::collections::HashSet::new();
            let mut pending = std::collections::VecDeque::from(host.drain_emits().unwrap());
            while let Some(body) = pending.pop_front() {
                if body["kind"] == "graph.node.nudges" || body["kind"] == "graph.node.adapter" {
                    let reply: String = inbox.call(serde_json::to_string(&body).unwrap()).unwrap();
                    let done = serde_json::from_str(&reply).unwrap();
                    let run = host.external_done(&done).unwrap();
                    assert_eq!(run.as_deref(), body["run_id"].as_str());
                    pending.extend(host.drain_emits().unwrap());
                } else if body["kind"] == "mag.model_turn" {
                    assert!(nodes.insert(body["node_id"].as_str().unwrap().to_owned()));
                    check
                        .call::<()>((serde_json::to_string(&body).unwrap(), root))
                        .unwrap();
                }
            }
            assert_eq!(nodes.len(), 5);
        };
        let begin = |run_id: &str, snapshot: &ExecutionModelSnapshot| {
            let begun = host
                .begin_run_with_metadata(RunMetadata {
                    run_id,
                    run_name: run_id,
                    session_id: (run_id == "paired").then_some("session"),
                    principal: None,
                    conversation_id: Some("root"),
                    model_snapshot: Some(snapshot),
                    parent_run_id: None,
                })
                .unwrap();
            assert!(begun.ok, "{:?}", begun.error);
        };
        begin("paired", &snapshot);
        let outcome = host
            .start_bound_program("paired", &workers.initial, &workers.operations, None)
            .unwrap();
        assert!(outcome.ok, "{:?}", outcome.error);
        check_firings(false);
        assert!(host
            .end_run("paired", crate::kernel::TeardownReason::Killed)
            .unwrap());
        let copied: String = lua
            .load("return nefor.json.encode(assert(require('nefor.model_snapshot').copy(source_snapshot)))")
            .eval()
            .unwrap();
        let copied = serde_json::from_str::<ExecutionModelSnapshot>(&copied).unwrap();
        begin("root-check", &copied);
        let outcome = host
            .start_bound_program("root-check", &leads.initial, &leads.operations, None)
            .unwrap();
        assert!(outcome.ok, "{:?}", outcome.error);
        check_firings(true);
    }

    pub(crate) fn fixture(path: &std::path::Path) {
        run(path)
    }
    fn run(path: &std::path::Path) {
        let lua = crate::config_lua::harness();
        let source = std::fs::read_to_string(path).expect("fixture");
        lua.load(source)
            .set_name(path.to_string_lossy())
            .exec()
            .expect("compaction contract");
    }
}
#[test]
fn canonical_manager_async_wire_contract() {
    runtime_tests::fixture(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/lua/mag-kernel/compaction_async_wire_test.lua"),
    );
}

#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
