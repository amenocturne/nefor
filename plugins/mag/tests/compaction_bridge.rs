//! The compaction policy of a run's models, from the source's snapshot to the
//! conversation manager.

#[path = "support/config_lua.rs"]
mod config_lua;
#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
#[path = "support/program.rs"]
mod program;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use mlua::{Function, Lua, Table};
use serde_json::{json, Value};

use program::{answer, compile, example_nodes, Mag};

const PROFILES: &str = "local profiles={}; for _,name in ipairs({'current','fast','efficient','standard','deep'}) do profiles[name]={provider='chatgpt',model='gpt-test',compaction_policy={soft_percent=60,step_percent=10,hard_percent=90}} end; return {provider='chatgpt',model='gpt-test',compaction_policy={kind='Disabled'},profiles=profiles}";

/// Checks the snapshot that the source copies for a run.
const COPY: &str = "local copy,err=require('nefor.model_snapshot').copy(source_snapshot); assert(copy,err); assert(copy.compaction_policy.kind=='Disabled'); for _,name in ipairs({'current','fast','efficient','standard','deep'}) do local p=copy.profiles[name].compaction_policy; assert(p.soft_percent==60 and p.step_percent==10 and p.hard_percent==90); assert(p~=source_snapshot.profiles[name].compaction_policy) end; return nefor.json.encode(copy)";

const WORKERS: &str = r#"import core.types.{}
import nefor.{>>>, AgentConfig, AuthoredModel, Node, TextAnswer, ToolApprovalPolicy, Toolset, agent, compile_graph, model_profile, sequence, source}
let resolve: fn(String) -> AuthoredModel = |profile| => AuthoredModel.ModelProfile(model_profile(profile))
let workers = map(|profile| => agent<String, String, TextAnswer>(profile, resolve, AgentConfig<String> {model:profile,system:"consumer regression",toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: []}}), ["current","fast","efficient","standard","deep"])
compile_graph(source("task", "begin") >>> sequence(workers))"#;

const LEADS: &str = r#"import core.map as maps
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
artifacts.compile(|g| => graph.add_edges(g, edges))"#;

/// Checks what a model's firing says of its policy, and that a worker compacts.
const CHECK: &str = r#"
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
        local writer = require('libs.conversation-manager').new()
        for i = 1, writes do
          assert(#rows == writes, 'preparation before the last receipt')
          local _, err, duplicate, event = writer:append(assert(rows[i].fact))
          assert(not err and not duplicate and event, err and err.code)
          receive { kind = 'conversation.fact.recorded', event = event }
        end
        assert(rows[writes + 1].kind == 'conversation.compaction.prepare.request')
      end
    end
"#;

/// Does the work of the nodes on the way to the models.
const INBOX: &str = r#"
    local reply
    local function publish(done)
      assert(not reply and done.kind == 'graph.node.done')
      reply = done
    end
    local project = require('nodes.adapter').new(publish, require('nodes.tool_outputs').new(),
      require('libs.model-context').new { result_bytes = 32768, round_bytes = 98304 })
    local receive = require('nodes.nudges').new(publish)
    return function(encoded)
      reply = nil
      local body = nefor.json.decode(encoded)
      project(body)
      receive(body)
      assert(reply and not reply.error, reply and reply.error)
      assert(#reply.outputs == 1)
      return nefor.json.encode(reply.outputs[1])
    end
"#;

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/nefor-agent")
}

#[test]
fn worker_and_lead_firings_carry_their_compaction_policy() {
    let lua = config_lua::harness();
    let snapshot: Table = lua.load(PROFILES).eval().unwrap();
    lua.globals().set("source_snapshot", snapshot).unwrap();
    let snapshot: String = lua.load(COPY).eval().unwrap();
    let snapshot: Value = serde_json::from_str(&snapshot).unwrap();
    assert_eq!(snapshot["compaction_policy"], json!({"kind": "Disabled"}));
    lua.globals()
        .set("example", examples().display().to_string())
        .unwrap();
    let models = Models {
        mag: Mag::with(&example_nodes(), &[]),
        check: lua.load(CHECK).eval().unwrap(),
        inbox: lua.load(INBOX).eval().unwrap(),
    };
    let model = json!({"model_snapshot": snapshot, "conversation_id": "root"});
    models.check_firings("lead-workflow", WORKERS, "subagent", &model);
    models.check_firings("agentic-loop", LEADS, "lead", &model);
}

struct Models {
    mag: Mag,
    check: Function,
    inbox: Function,
}

impl Models {
    /// Runs the program up to its five models.
    fn check_firings(&self, from: &str, source: &str, principal: &str, model: &Value) {
        let program = compile(source).unwrap();
        let mut request = model.clone();
        request["principal"] = json!(principal);
        self.mag
            .execute(from, principal, &program, request)
            .unwrap();
        let mut models = HashSet::new();
        loop {
            let events = self.mag.take_events();
            if events.is_empty() {
                break;
            }
            for body in events {
                let encoded = serde_json::to_string(&body).unwrap();
                if body["kind"] == "graph.node.nudges" || body["kind"] == "graph.node.adapter" {
                    let output: String = self.inbox.call(encoded).unwrap();
                    let output: Value = serde_json::from_str(&output).unwrap();
                    let wire = output["wire"].as_str().unwrap();
                    let answered = answer(&body, wire, output["value"].clone());
                    assert!(self.mag.done(&answered));
                } else if body["kind"] == "mag.model_turn" {
                    assert!(models.insert(body["node_id"].to_string()));
                    let is_lead = principal == "lead";
                    self.check.call::<()>((encoded, is_lead)).unwrap();
                }
            }
        }
        assert_eq!(models.len(), 5);
        self.mag.kill(principal);
        self.mag.take_events();
    }
}

#[test]
fn canonical_manager_async_wire_contract() {
    let test = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/lua/mag-kernel/compaction_async_wire_test.lua");
    let source = std::fs::read_to_string(&test).unwrap();
    let lua: Lua = config_lua::harness();
    lua.load(source)
        .set_name(test.to_string_lossy())
        .exec()
        .expect("compaction contract");
}
