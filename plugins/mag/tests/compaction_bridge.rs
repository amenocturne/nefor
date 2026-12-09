#[path = "support/backend.rs"]
mod backend;
#[path = "../src/bridge.rs"]
mod bridge;
#[path = "../src/error.rs"]
mod error;
#[path = "../src/graph/mod.rs"]
mod graph;
#[path = "../src/graph_runtime.rs"]
mod graph_runtime;
#[path = "../src/lua_kernel.rs"]
mod lua_kernel;
#[path = "support/runtimes.rs"]
mod runtimes;
#[path = "../src/rust_runtime.rs"]
mod rust_runtime;
#[path = "../src/work_bridge.rs"]
mod work_bridge;
use runtimes::{kernel_entry, load_runtime};
// The runtime is the graph runtime and bridge consumer, as in the plugin binary.
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/runtime.rs"));
mod kernel {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/kernel.rs"));
}
mod runtime_tests {
    use crate::kernel::{ExecutionModelSnapshot, RunMetadata};
    #[test]
    fn source_config_policy_and_personal_agents_are_runtime_consumers() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let host = crate::runtimes::shipped(root.display().to_string(), None);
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
        let artifact = mag::compile_with_inputs_and_module_roots_and_options_and_syntax(
            &source,
            &root,
            serde_json::json!({"factory_contracts":host.registry_contracts().unwrap()}),
            &[root.join("../../mag/lib"), module_root],
            mag::CompilerOptions::default(),
            mag::SyntaxMode::New,
        )
        .unwrap();
        let mut initial = artifact["program"]["initial"].clone();
        for actor in initial["actors"].as_array_mut().unwrap() {
            actor["params"] = actor["params"]["value"].clone();
        }
        for message in initial["messages"].as_array_mut().unwrap() {
            message["content"] = message["content"]["value"].clone();
        }
        // Observe parameters at the real factory constructor, retaining its implementation and async boundary.
        // The shipped registry holds each constructor since it was seeded.
        host.work_lua().load("local factory=require('factories.llm'); local registry=require('shipped-registry'); captured={}; for _,variant in ipairs({factory,factory.full_turn,factory.prompt_only}) do local entry=registry.factories[variant.declaration.name]; local original=entry.construct; entry.construct=function(id,params,emit,deps) captured[id]={params=params,root=deps.conversation.is_root,facet=deps.compaction}; return original(id,params,emit,deps) end end").exec().unwrap();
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
            .start_bound_program("paired", &initial, &[], None)
            .unwrap();
        assert!(outcome.ok, "{:?}", outcome.error);
        host.work_lua().load("local n=0; for _,c in pairs(captured) do n=n+1; local p=c.params.compaction_policy; assert(p.soft_percent==60 and p.step_percent==10 and p.hard_percent==90); assert(type(c.facet.barrier)=='function') end; assert(n==5, 'every personal profile constructs')").exec().unwrap();
        let initial = &initial;
        let mut root_graph = initial.clone();
        for actor in root_graph["actors"].as_array_mut().unwrap() {
            // Agents run text models as model-turn (with tools) or model-prompt.
            if matches!(
                actor["factory"].as_str(),
                Some("nefor.factory.model-turn" | "nefor.factory.model-prompt")
            ) {
                actor["params"]["conversation_id"] = serde_json::json!("root");
            }
        }
        host.work_lua().load("captured={}").exec().unwrap();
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
            .start_bound_program("root-check", &root_graph, &[], None)
            .unwrap();
        assert!(outcome.ok, "{:?}", outcome.error);
        host.work_lua().load("local n=0; for _,c in pairs(captured) do n=n+1; assert(c.root and c.params.compaction_policy.kind=='Disabled') end; assert(n==5)").exec().unwrap();
    }

    pub(crate) fn fixture(path: &std::path::Path) {
        run(path)
    }
    fn run(path: &std::path::Path) {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let host = crate::runtimes::shipped(root.display().to_string(), None);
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
fn production_lazy_injection_and_fact_ack() {
    runtime_tests::fixture(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/lua/mag-kernel/compaction_lowering_test.lua"),
    );
}

#[test]
fn context_receipts_require_the_open_matching_provider_edge() {
    use serde_json::json;
    let mut bridge = bridge::CapabilityBridge::new("tool-gate", "actions");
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
    bridge.forget("native-1");
    assert_eq!(bridge.context_inclusion_request_id("p", kind, body), None);
}
