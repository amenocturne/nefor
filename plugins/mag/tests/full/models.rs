//! Which model a node asks: the one the author wrote, or that of a profile, which
//! the run was started with.

use serde_json::{json, Value};

use crate::program::{compile, Event};
use crate::stage::{dispatched, request_to, Stage};

/// One agent `worker` with the model that `model` says, answering a `answer`.
fn agent(model: &str, answer: &str) -> String {
    format!(
        r#"
import core.types.{{}}
import nefor.actors.{{}}
import nefor.artifact.{{}}
import nefor.contracts.{{}}
import nefor.graph.{{}}
type InvestigationInput {{prompt: String}}
type Answer {{answer: String}}
let resolve: fn(Unit) -> nefor.actors.AuthoredModel = |_| => nefor.actors.AuthoredModel.{model}
let start = nefor.graph.source("task", InvestigationInput {{prompt: "answer"}})
let worker = nefor.actors.agent<Unit, InvestigationInput, {answer}>("worker", resolve, nefor.actors.AgentConfig<Unit> {{model: nil, system: "", toolset: nefor.contracts.Toolset {{policy: nefor.contracts.ToolApprovalPolicy.Default, tools: []}}}})
let result = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, {answer}>>("result")
nefor.artifact.compile(|graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, worker), nefor.graph.edge(worker, result)]))
"#
    )
}

const TEXT: &str = "nefor.contracts.TextAnswer";
const AUTHORED: &str = r#"ResolvedModel(nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "authored-provider", model: "authored-model", reasoning_effort: nefor.actors.reasoning_effort("authored-effort")})"#;

fn profile(name: &str) -> String {
    format!(r#"ModelProfile(nefor.actors.model_profile("{name}"))"#)
}

fn model(name: &str, effort: &str, options: Value) -> Value {
    json!({"provider": format!("{name}-provider"), "model": format!("{name}-model"),
        "reasoning_effort": effort, "provider_options": options,
        "compaction_policy": {"kind": "Disabled"}})
}

/// Starts a workflow with the models of `snapshot`, and gives what it does.
fn launch(host: &Stage, run: &str, source: &str, snapshot: &Value) -> Vec<Event> {
    let program = compile(host, source).unwrap();
    let about = json!({"principal": "subagent", "conversation_id": "conversation",
        "model_snapshot": snapshot});
    host.execute("lead-workflow", run, &program, about).unwrap();
    host.drain()
}

/// Adds a second agent like the one in `source` to a run.
fn add_agent(host: &Stage, run: &str, source: &str) -> Vec<Event> {
    let other = source
        .replace("\"task\"", "\"patch-task\"")
        .replace("\"worker\"", "\"patch\"")
        .replace("\"result\"", "\"patch-result\"");
    let mut delta = compile(host, &other).unwrap()["program"]["initial"].take();
    delta.as_object_mut().unwrap().remove("result");
    let delta = json!({"format": "nefor.mag", "version": 4, "kind": "delta", "delta": delta});
    host.apply(run, &delta).unwrap();
    host.drain()
}

fn assert_asks(events: &[Event], name: &str, effort: &str, options: Value) {
    let request = request_to(events, &format!("{name}-provider"));
    assert_eq!(request["model"], format!("{name}-model"));
    assert_eq!(request["reasoning_effort"], effort);
    assert_eq!(request["provider_options"], options);
    assert!(request.get("model_profile").is_none());
}

fn assert_refused(host: &Stage, run: &str, events: &[Event], message: &str) {
    assert!(!events.iter().any(dispatched), "{events:?}");
    let result = host.result(run);
    assert_eq!(result["value"]["constructor"], "Error");
    let reason = &result["value"]["value"]["reason"];
    assert_eq!(reason["constructor"], "ProviderError");
    assert_eq!(reason["value"]["message"], message);
}

#[test]
fn an_authored_model_is_asked_whatever_the_run_was_started_with() {
    let host = Stage::new();
    let snapshot = model("first", "low", json!({"service_tier": "fast"}));
    for answer in [TEXT, "Answer"] {
        let events = launch(&host, answer, &agent(AUTHORED, answer), &snapshot);
        assert_asks(&events, "authored", "authored-effort", json!({}));
    }

    let mut program = compile(&host, &agent(AUTHORED, TEXT)).unwrap();
    let actors = program["program"]["initial"]["actors"].as_array_mut();
    let mut actors = actors.unwrap().iter_mut();
    let llm = actors.find(|actor| actor["id"] == "worker.llm").unwrap();
    llm["params"]["value"]["reasoning_effort"] = json!({"present": true, "value": ""});
    host.start("malformed", &program);
    let events = host.drain();
    assert_refused(
        &host,
        "malformed",
        &events,
        "invalid reasoning_effort binding",
    );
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
    for (run, answer, factory) in [
        ("text", TEXT, "nefor.factory.model-turn"),
        ("typed", "Answer", "nefor.factory.structured-turn"),
    ] {
        let source = agent(&profile("fast"), answer);
        let events = launch(&host, run, &source, &snapshot("first", "low"));
        let mut spawned = events
            .iter()
            .filter(|event| event["kind"] == "mag.actor_spawned");
        let llm = spawned.find(|event| event["id"] == "worker.llm").unwrap();
        assert_eq!(llm["factory"], factory);
        assert_asks(&events, "first", "low", fast.clone());
    }
    let source = agent(&profile("fast"), TEXT);
    let events = launch(&host, "later", &source, &snapshot("later", "high"));
    assert_asks(&events, "later", "high", fast.clone());
    let events = add_agent(&host, "text", &source);
    assert_asks(&events, "first", "low", fast);
}

#[test]
fn a_profile_takes_nothing_from_the_current_model() {
    let host = Stage::new();
    let mut snapshot = model("current", "high", json!({"service_tier": "fast"}));
    let mut standard = model("standard", "medium", json!(null));
    standard.as_object_mut().unwrap().remove("provider_options");
    snapshot["profiles"] = json!({"standard": standard});
    let source = agent(&profile("standard"), TEXT);
    let events = launch(&host, "standard", &source, &snapshot);
    assert_asks(&events, "standard", "medium", json!({}));

    let events = launch(&host, "missing", &agent(&profile("fast"), TEXT), &snapshot);
    let message = r#"model profile "fast" is absent from the run model_snapshot"#;
    assert_refused(&host, "missing", &events, message);
}
