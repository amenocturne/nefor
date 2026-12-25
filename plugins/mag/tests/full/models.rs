//! Which model an agent asks: the one that the author wrote down, or that of a profile, which
//! the run was started with.

use serde_json::{json, Value};

use crate::program::{compile, Event};
use crate::stage::{request_to, Stage};

/// Agents with this model, each of which takes the answer of the one before it.
fn agents(model: &str, ids: &[&str]) -> Value {
    let first = format!("start >>> worker<String>(\"{}\")", ids[0]);
    let chain = ids[1..].iter().fold(first, |chain, id| {
        format!("{chain} >>> worker<Result<AgentError, TextAnswer>>(\"{id}\")")
    });
    let source = format!(
        r#"
import core.types.{{Option, Result}}
import nefor.{{>>>, AgentConfig, AgentError, Compaction, FixedModel, Model, Node, TextAnswer, ToolApprovalPolicy, Toolset, agent, compile_graph, source}}
let config = AgentConfig {{
  model: Model.{model}, role: Option.None, system: "Work.", corrections: 0, compaction: Compaction.Never,
  toolset: Toolset {{policy: ToolApprovalPolicy.Default, tools: []}},
}}
let worker<I>: fn(String) -> Node<I, Result<AgentError, TextAnswer>> = |id| => agent<I, TextAnswer>(id, config)
let start = source("task", "answer")
compile_graph({chain})"#
    );
    compile(&source).unwrap()
}

fn model(name: &str, effort: &str, options: Value) -> Value {
    json!({"provider": format!("{name}-provider"), "model": format!("{name}-model"),
        "reasoning_effort": effort, "provider_options": options,
        "compaction_policy": {"kind": "Disabled"}})
}

/// Starts a workflow with the models of `snapshot`, and gives what it does.
fn launch(host: &Stage, run: &str, program: &Value, snapshot: &Value) -> Vec<Event> {
    let about = json!({"principal": "subagent", "conversation_id": "conversation",
        "model_snapshot": snapshot});
    host.execute("lead-workflow", run, program, about).unwrap();
    host.drain()
}

fn assert_asks(events: &[Event], name: &str, effort: &str, options: &Value) {
    let request = request_to(events, &format!("{name}-provider"));
    assert_eq!(request["model"], format!("{name}-model"));
    assert_eq!(request["reasoning_effort"], effort);
    assert_eq!(
        request.get("provider_options"),
        options.as_object().map(|_| options)
    );
}

#[test]
fn a_model_that_is_written_down_is_asked_whatever_the_run_was_started_with() {
    let host = Stage::new();
    let written = r#"Fixed(FixedModel {provider: "written-provider", model: "written-model", reasoning_effort: Option.Some("some-effort")})"#;
    let snapshot = model("first", "low", json!({"service_tier": "fast"}));
    let events = launch(&host, "run", &agents(written, &["worker"]), &snapshot);
    assert_asks(&events, "written", "some-effort", &json!(null));
}

#[test]
fn a_profile_is_that_of_the_run_for_as_long_as_it_lives() {
    let host = Stage::new();
    let fast = json!({"service_tier": "fast"});
    let snapshot = |name: &str, effort: &str| {
        let mut snapshot = model("current", "high", json!({"service_tier": "slow"}));
        snapshot["profiles"] = json!({"fast": model(name, effort, fast.clone())});
        snapshot
    };
    let profile = r#"Profile("fast")"#;
    let chain = agents(profile, &["worker", "second"]);
    let asked = launch(&host, "chain", &chain, &snapshot("first", "low"));
    assert_asks(&asked, "first", "low", &fast);
    let later = agents(profile, &["worker"]);
    let events = launch(&host, "later", &later, &snapshot("later", "high"));
    assert_asks(&events, "later", "high", &fast);
    host.say(request_to(&asked, "first-provider"), "done");
    assert_asks(&host.drain(), "first", "low", &fast);
}

#[test]
fn a_profile_that_the_run_does_not_have_fails_it() {
    let host = Stage::new();
    let mut snapshot = model("current", "high", json!({"service_tier": "fast"}));
    snapshot["profiles"] = json!({"standard": model("standard", "medium", json!(null))});
    let missing = agents(r#"Profile("fast")"#, &["worker"]);
    launch(&host, "missing", &missing, &snapshot);
    let failure = host.failure("missing");
    assert!(failure.contains(r#"no model profile "fast""#), "{failure}");
}

/// What a graph gives to the port `Options` goes before the model of the agent.
#[test]
fn a_graph_can_choose_the_model_while_it_runs() {
    let host = Stage::new();
    let program = compile(
        r#"
import core.types.{Option}
import nefor.{AgentConfig, Compaction, Failure, Model, TextAnswer, ToolApprovalPolicy, Toolset, source}
import nefor.agent as parts
import nefor.artifact.{compile}
import nefor.graph.{add_edges, output}
import nefor.graph.named.{edge, input_alternative, subgraph, whole_output}
import nefor.nudges.{NudgesConfig}
import core.map.{empty}
import nefor.turn.{GenerationSelection}
import nefor.contracts.{OptionalIdentifier}
let config = AgentConfig {
  model: Model.Profile("current"), role: Option.None, system: "Work.", corrections: 0, compaction: Compaction.Never,
  toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: []},
}
let worker = parts.agent_with_ports("worker", config, NudgesConfig {waits_for_workflows: true})
let task = source("task", "Start")
let choice = source("choice", GenerationSelection {
  provider: "chosen-provider", model: "chosen-model",
  reasoning_effort: OptionalIdentifier {present: true, value: "low"}, provider_options: empty<String, JsonValue>(),
})
type Ended = Final(TextAnswer) | Failed(Failure) | Cancelled(Unit)
let ended = output<Ended>("ended")
let ways = ["Final", "Failed", "Cancelled"]
let end = subgraph(ended, map(|way| => input_alternative(way, ended, way), ways), [])
compile(|graph| => add_edges(graph, concat([
  edge(subgraph(choice, [], [whole_output("choice", choice)]), "choice", worker, "Options"),
  edge(subgraph(task, [], [whole_output("text", task)]), "text", worker, "Prompt"),
], map(|way| => edge(worker, way, end, way), ways))))"#,
    )
    .unwrap();
    let mut snapshot = model("current", "high", json!(null));
    snapshot["profiles"] = json!({"current": snapshot});
    let events = launch(&host, "run", &program, &snapshot);
    assert_asks(&events, "chosen", "low", &json!({}));
}
