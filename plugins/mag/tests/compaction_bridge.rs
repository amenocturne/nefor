#[path = "../src/bridge.rs"]
mod bridge;
#[path = "../src/error.rs"]
mod error;
#[path = "../src/graph/mod.rs"]
mod graph;
#[path = "../src/rust_runtime.rs"]
mod rust_runtime;
#[path = "../src/work_bridge.rs"]
mod work_bridge;
// The runtime is the graph runtime and bridge consumer, as in the plugin binary.
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/runtime.rs"));

/// The work host the graph runtime loads.
#[allow(dead_code)]
fn work_host() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lua/mag-kernel/work-host.lua")
}
mod kernel {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/kernel.rs"));
}
mod runtime_tests {
    use crate::kernel::{ExecutionModelSnapshot, RunMetadata};
    #[test]
    fn source_config_policy_and_personal_agents_are_runtime_consumers() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let host = crate::rust_runtime::RustRuntime::load(
            &crate::work_host(),
            &[root.join("../../lua")],
            root.display().to_string(),
        )
        .expect("the shipped graph runtime loads");
        // Default regression exercises the consumer shape; the opt-in path reads the real source config.
        let config = std::env::var_os("NEFOR_SOURCE_CONFIG").map(std::path::PathBuf::from);
        let snapshot_source = match &config {
            Some(config) => format!("local resolver = dofile({}); return resolver.resolve({{provider='chatgpt',model='gpt-6-astra',reasoning_effort='high'}})", serde_json::to_string(&config.join("config/model-profiles.lua")).unwrap()),
            None => "local profiles={}; for _,name in ipairs({'current','fast','efficient','standard','deep'}) do profiles[name]={provider='chatgpt',model='gpt-test',compaction_policy={soft_percent=60,step_percent=10,hard_percent=90}} end; return {provider='chatgpt',model='gpt-test',compaction_policy={kind='Disabled'},profiles=profiles}".to_owned(),
        };
        let snapshot: mlua::Table = host.work_lua().load(&snapshot_source).eval().unwrap();
        host.work_lua()
            .globals()
            .set("source_snapshot", snapshot)
            .unwrap();
        let encoded: String = host.work_lua().load("local copy,err=require('nefor.model_snapshot').copy(source_snapshot); assert(copy,err); assert(copy.compaction_policy.kind=='Disabled'); for _,name in ipairs({'current','fast','efficient','standard','deep'}) do local p=copy.profiles[name].compaction_policy; assert(p.soft_percent==60 and p.step_percent==10 and p.hard_percent==90); assert(p~=source_snapshot.profiles[name].compaction_policy) end; return nefor.json.encode(copy)").eval().unwrap();
        let snapshot = serde_json::from_str::<ExecutionModelSnapshot>(&encoded)
            .unwrap()
            .validate()
            .unwrap();
        assert!(snapshot.compaction_policy == serde_json::json!({"kind":"Disabled"}));
        if let Some(config) = &config {
            host.work_lua()
                .globals()
                .set(
                    "profile_resolver_path",
                    config.join("config/model-profiles.lua").to_str().unwrap(),
                )
                .unwrap();
            let disabled: String = host.work_lua().load(r#"
                local getenv = os.getenv
                os.getenv = function(key)
                    if key == "NEFOR_DISTRIBUTION" then return "nefor-glm" end
                    return getenv(key)
                end
                local ok, resolver = pcall(dofile, profile_resolver_path)
                os.getenv = getenv
                assert(ok, resolver)
                local snapshot, err = require("nefor.model_snapshot").copy(resolver.resolve({provider="chatgpt",model="gpt-6-astra"}))
                assert(snapshot, err)
                assert(snapshot.compaction_policy.kind == "Disabled")
                for _, profile in pairs(snapshot.profiles) do assert(profile.compaction_policy.kind == "Disabled") end
                return nefor.json.encode(snapshot)
            "#).eval().unwrap();
            let disabled = serde_json::from_str::<ExecutionModelSnapshot>(&disabled)
                .unwrap()
                .validate()
                .unwrap();
            assert!(disabled.compaction_policy == serde_json::json!({"kind":"Disabled"}));
            assert!(
                disabled
                    .profiles
                    .values()
                    .all(|profile| profile.compaction_policy
                        == serde_json::json!({"kind":"Disabled"}))
            );
        }
        let module_root = config
            .as_ref()
            .map(|c| c.join("mag/lib"))
            .unwrap_or_else(|| root.join("../../examples/nefor-agent/mag/lib"));
        let source = r#"import agents.{}
import nefor.{>>>, TextAnswer, ToolApprovalPolicy, Toolset, compile_graph, sequence, source}
let workers = indexed_map(((|index, model| => agents.agent<String, TextAnswer>(str(index), agents.AgentConfig {workflow_start: agents.no_workflow_start, model:model,system:"paired config",toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: []}})): fn(Int, agents.Model) -> nefor.Node<String, core.types.Result<nefor.AgentError, TextAnswer>>), [agents.current,agents.fast,agents.efficient,agents.standard,agents.deep])
compile_graph(source("task", "begin") >>> sequence(workers))"#;
        let source = if config.is_some() {
            source
        } else {
            r#"import nefor.{>>>, AgentConfig, WorkerConfig, WorkflowStart, AuthoredModel, Node, TextAnswer, ToolApprovalPolicy, Toolset, agent, compile_graph, model_profile, sequence, source}
let resolve: fn(String) -> AuthoredModel = |profile| => AuthoredModel.ModelProfile(model_profile(profile))
let workers = map(((|profile| => agent<String, String, TextAnswer>(profile, resolve, WorkerConfig<String> {workflow_start: WorkflowStart.Disabled, agent: AgentConfig<String> {model:profile,system:"consumer regression",toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: []}}})): fn(String) -> Node<String, core.types.Result<nefor.AgentError, TextAnswer>>), ["current","fast","efficient","standard","deep"])
compile_graph(source("task", "begin") >>> sequence(workers))"#
        };
        let source = format!("import core.types.{{}}\n{source}");
        let roots = [
            crate::mag_checkout::root().join("lib"),
            root.join("../../mag/lib"),
            module_root,
        ];
        let compile = |source: &str| {
            let artifact = mag::compile_with_inputs_and_module_roots_and_options_and_syntax(
                source,
                &root,
                serde_json::json!({"factory_contracts":host.registry_contracts().unwrap()}),
                &roots,
                mag::CompilerOptions::default(),
                mag::SyntaxMode::New,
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
artifacts.compile((|g| => graph.add_edges(g, edges)) : fn(graph.Graph) -> graph.Graph)"#,
        );
        let lua = host.work_lua();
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
            local input = require('runtime.mag-stock-input')
            local stock = require('runtime.mag-stock-turn')
            return function(encoded, root)
              local fire = nefor.json.decode(encoded)
              local settings = assert(input.resolve(fire))
              assert(fire.params.root_conversation == root)
              if root then
                assert(fire.input.constructor == 'Begin')
                assert(fire.params.model_profile.value == fire.input.value.turn_id)
              end
              assert(settings.root == root)
              local p = settings.compaction_policy
              if root then
                assert(settings.conversation_id == 'root' and p.kind == 'Disabled')
              else
                assert(p.kind == 'Thresholds' and p.soft_percent == 60 and p.step_percent == 10 and p.hard_percent == 90)
                local rows = {}
                local receive = stock(function(factory, deps)
                  return factory.new(function(body) rows[#rows + 1] = body end, deps)
                end, { projection = require("libs.model-context").new(require("libs.model-context-policy")), catalog = {} })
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
            local receive = require('runtime.mag-nudges').new(function(done)
              assert(not reply and done.kind == 'graph.node.done')
              reply = done
            end)
            return function(encoded)
              reply = nil
              receive(nefor.json.decode(encoded))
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
                if body["kind"] == "graph.node.nudges" {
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
        let copied: String = host
            .work_lua()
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

    /// The model program of the compaction lowering cases: one llm actor
    /// answering one user turn.
    fn lowering_program(params: &serde_json::Value) -> serde_json::Value {
        use serde_json::json;
        let named = |name: &str| json!({"kind": "named", "name": name, "arguments": []});
        let id = |descriptor: &serde_json::Value| crate::graph::semantic::id(descriptor).unwrap();
        let provider_input = named("nefor.contracts.ProviderInput");
        let text_answer = named("nefor.contracts.TextAnswer");
        let agent_error = named("nefor.contracts.AgentError");
        let tool_calls = named("nefor.wire.ToolCalls");
        let result_type = json!({"kind": "adt", "name": "core.types.Result",
            "arguments": [agent_error, text_answer], "constructors": [
                {"name": "Error", "payload": agent_error}, {"name": "Ok", "payload": text_answer}]});
        let port = |wire: &str, descriptor: &serde_json::Value| {
            json!({"endpoint": {"constructor": "ActorEndpoint", "value": {"id": "agent"}},
                "type": descriptor, "type_id": id(descriptor), "wire": wire})
        };
        let input = port("generic-provider.ProviderOut", &provider_input);
        let result = port("nefor.agent.Result", &result_type);
        let mut actor_params = json!({"tool_approval_policy": {"constructor": "Default"},
            "model": "m", "provider": "prov", "system": "answer",
            "output_type": "text-answer-id", "error_type": "agent-error-id",
            "provider_error_type": "provider-error-id"});
        for (key, value) in params.as_object().unwrap() {
            actor_params[key] = value.clone();
        }
        let turn = json!({"messages": [{"role": "user", "content": "hi"}]});
        json!({
            "actors": [{"id": "agent", "factory": "llm", "type_arguments": [result_type],
                "params": actor_params,
                "evidence": {"version": 2, "identity": "nefor.factory.llm",
                    "arguments": [result_type], "input": provider_input, "output": result_type},
                "input": input,
                "outputs": [port("generic-tool.ToolCalls", &tool_calls), result]}],
            "routes": [],
            "messages": [{"to": input, "transforms": [], "semantic_type": provider_input,
                "semantic_type_id": id(&provider_input), "content": {
                    "kind": "generic-provider.ProviderOut", "value": turn,
                    "semantic_value": turn, "messages": turn["messages"]}}],
            "kills": [],
            "nodes": [{"path": ["agent"], "members": ["agent"]}],
            "result": {"from": {"type": result_type, "type_id": id(&result_type),
                "leaves": [{"port": result, "steps": []}], "through": []}},
        })
    }

    /// Ported from `compaction_lowering_test.lua`: the model constructor gets
    /// the lowered compaction policy and a compaction facet whose barrier
    /// settles only on the conversation manager's matching fact, after the
    /// runtime pumps; a read pending at a kill never resumes.
    #[test]
    fn production_lazy_injection_and_fact_ack() {
        use mlua::LuaSerdeExt;
        use serde_json::json;
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let host = crate::rust_runtime::RustRuntime::load(
            &crate::work_host(),
            &[root.join("../../lua")],
            root.display().to_string(),
        )
        .expect("the shipped graph runtime loads");
        let lua = host.work_lua();
        // Observe the real lazy construction without running a provider.
        lua.load(
            "local registry = require('shipped-registry')
             registry.factories['llm'].construct = function(id, params, _emit, deps)
               captured = { params = params, deps = deps }
               return { id = id, deliver = function() return nil end }
             end",
        )
        .exec()
        .unwrap();
        let thresholds = json!({"soft_percent": 60, "step_percent": 10, "hard_percent": 90});
        let disabled = json!({"constructor": "Disabled", "value": null});
        let current = |root_conversation: bool| {
            let mut params = json!({"model_profile": {"present": true, "value": "current"},
                "compaction_policy": disabled});
            if root_conversation {
                params["conversation_id"] = json!("root");
            }
            params
        };
        let cases = [
            ("profile", current(false), None, Some(&thresholds), false),
            (
                "direct",
                json!({"compaction_policy": {"constructor": "Thresholds", "value": thresholds}}),
                None,
                Some(&thresholds),
                false,
            ),
            ("root", current(true), None, None, true),
            (
                "root-enabled",
                json!({"conversation_id": "root",
                    "model_profile": {"present": true, "value": "disabled"},
                    "compaction_policy": disabled}),
                Some(&thresholds),
                Some(&thresholds),
                true,
            ),
            (
                "dynamic-relocated-worker",
                current(false),
                None,
                Some(&thresholds),
                false,
            ),
        ];
        for (run_id, params, top_policy, expected, is_root) in cases {
            let snapshot: ExecutionModelSnapshot = serde_json::from_value(json!({
            "provider": "p", "model": "m",
            "compaction_policy": top_policy.cloned().unwrap_or(json!({"kind": "Disabled"})),
            "profiles": {
                "current": {"provider": "p", "model": "m", "compaction_policy": thresholds},
                "disabled": {"provider": "p", "model": "m",
                    "compaction_policy": {"kind": "Disabled"}},
            }}))
            .unwrap();
            let snapshot = snapshot.validate().unwrap();
            lua.load("captured = nil").exec().unwrap();
            let begun = host
                .begin_run_with_metadata(RunMetadata {
                    run_id,
                    run_name: run_id,
                    session_id: None,
                    principal: None,
                    conversation_id: Some("root"),
                    model_snapshot: Some(&snapshot),
                    parent_run_id: None,
                })
                .unwrap();
            assert!(begun.ok, "{run_id}: {:?}", begun.error);
            let graph = lowering_program(&params);
            let started = host.start_bound_program(run_id, &graph, &[], None).unwrap();
            assert!(started.ok, "{run_id}: {:?}", started.error);

            lua.globals().set("run_id", run_id).unwrap();
            let fact: String = lua
                .load(
                    "assert(captured, 'factory constructed')
                     local facet = captured.deps.compaction
                     for _, op in ipairs({'barrier', 'read', 'prepare', 'append_notice',
                         'bind_notice', 'acknowledge_notice', 'request_compaction',
                         'cancel_compaction', 'detach'}) do
                       assert(type(facet[op]) == 'function', op)
                     end
                     local cid = captured.deps.conversation.id
                     local eid = run_id .. '/test-fact'
                     captured.deps.conversation.emit({ event_id = eid, conversation_id = cid })
                     settled = false
                     facet.barrier({ conversation_id = cid }, function(outcome)
                       assert(outcome.kind == 'Ok' and outcome.value.watermark == 12)
                       settled = true
                     end)
                     return nefor.json.encode({ event_id = eid, conversation_id = cid, sequence = 12 })",
                )
                .eval()
                .unwrap();
            let fact: serde_json::Value = serde_json::from_str(&fact).unwrap();
            let recorded = json!({"kind": "conversation.fact.recorded", "event": fact});
            let settled = || lua.globals().get::<bool>("settled").unwrap();
            host.drain_emits().unwrap();
            assert!(!settled(), "{run_id}: no fact yet");
            host.canonical_event("wrong-source", recorded.as_object().unwrap())
                .unwrap();
            host.drain_emits().unwrap();
            assert!(
                !settled(),
                "{run_id}: only the conversation manager's fact counts"
            );
            host.canonical_event("conversation-manager", recorded.as_object().unwrap())
                .unwrap();
            assert!(!settled(), "{run_id}: the barrier settles at the pump");
            host.drain_emits().unwrap();
            assert!(settled(), "{run_id}: the matching fact settles the barrier");

            lua.globals().set("expected_root", is_root).unwrap();
            lua.globals()
                .set(
                    "expected",
                    match expected {
                        Some(expected) => lua.to_value(expected).unwrap(),
                        None => mlua::Value::Nil,
                    },
                )
                .unwrap();
            let pending: String = lua
                .load(
                    "assert(captured.deps.conversation.is_root == expected_root)
                     local actual = captured.params.compaction_policy
                     if expected == nil then assert(actual.kind == 'Disabled') else
                       assert(actual.soft_percent == expected.soft_percent
                         and actual.hard_percent == expected.hard_percent)
                     end
                     resumed_after_kill = false
                     local pending = captured.deps.compaction.read(
                       { conversation_id = captured.deps.conversation.id, min_watermark = 12 },
                       function() resumed_after_kill = true end)
                     return pending.id",
                )
                .eval()
                .unwrap();
            let conversation: String = lua
                .load("return captured.deps.conversation.id")
                .eval()
                .unwrap();
            assert!(host
                .end_run(run_id, crate::kernel::TeardownReason::Killed)
                .unwrap());
            let snapshot_event = json!({"kind": "conversation.context.snapshot",
                "request_id": pending, "conversation_id": conversation, "found": true,
                "context": {"watermark": 12}});
            host.canonical_event("conversation-manager", snapshot_event.as_object().unwrap())
                .unwrap();
            host.drain_emits().unwrap();
            assert!(
                !lua.globals().get::<bool>("resumed_after_kill").unwrap(),
                "{run_id}: a read pending at the kill never resumes"
            );
        }
    }

    pub(crate) fn fixture(path: &std::path::Path) {
        run(path)
    }
    fn run(path: &std::path::Path) {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let host = crate::rust_runtime::RustRuntime::load(
            &crate::work_host(),
            &[root.join("../../lua")],
            root.display().to_string(),
        )
        .expect("the shipped graph runtime loads");
        let source = std::fs::read_to_string(path).expect("fixture");
        host.work_lua()
            .load(source)
            .set_name("compaction_broker_test")
            .exec()
            .expect("broker contract");
    }
}
#[test]
fn asynchronous_compaction_broker_contract() {
    runtime_tests::fixture(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/lua/mag-kernel/compaction_broker_test.lua"),
    );
}

#[test]
fn canonical_manager_async_wire_contract() {
    runtime_tests::fixture(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/lua/mag-kernel/compaction_async_wire_test.lua"),
    );
}
#[test]
fn live_provider_preparation_contract() {
    runtime_tests::fixture(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/lua/mag-kernel/compaction_preparation_test.lua"),
    );
}

#[test]
fn context_receipts_require_the_open_matching_provider_edge() {
    use serde_json::json;
    let mut bridge = bridge::CapabilityBridge::new("tool-gate");
    let invoke = json!({"kind":"tool.invoke","class":"provider","id":"native-1","name":"p",
        "args":{"conversation_id":"c","model":"m","context_watermark":17,"notice_id":"n","epoch_id":"e"}});
    let emitted = bridge
        .translate_emit(invoke.as_object().unwrap().clone())
        .unwrap();
    assert_eq!(emitted[0]["context_watermark"], 17);
    assert_eq!(emitted[0]["notice_id"], "n");
    assert_eq!(emitted[0]["epoch_id"], "e");
    let receipt = json!({"request_id":"native-1","provider":"p"});
    let body = receipt.as_object().unwrap();
    let kind = "conversation.provider.context_included";
    assert_eq!(
        bridge.context_inclusion_request_id("p", kind, body),
        Some("native-1")
    );
    assert_eq!(
        bridge.context_inclusion_request_id("other", kind, body),
        None
    );
    assert_eq!(
        bridge.context_inclusion_request_id("conversation-manager", kind, body),
        None
    );
    assert_eq!(
        bridge.context_inclusion_request_id("p", "other", body),
        None
    );
}

#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
