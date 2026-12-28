//! The turns of agents: what a model is asked, and when.

use serde_json::{json, Value};

use crate::program::{compile, Event};
use crate::stage::{dispatched, provider_request, shell_step, tool_invoke, Stage, ASKED};

/// A workflow for agents of the `config`, which can call these tools.
fn program(tools: &[&str], workflow: &str) -> Value {
    let source = format!(
        r#"
import core.types.{{Option, Result}}
import nefor.{{
  >>>, AgentConfig, AgentError, Compaction, FixedModel, Model, TextAnswer, ToolApprovalPolicy, Toolset, agent,
  compile_graph, source
}}
let config = AgentConfig {{
  model: Model.Fixed(FixedModel {{provider: "mock-provider", model: "mock-model", reasoning_effort: Option.None}}),
  role: Option.None, system: "Work.", corrections: 1, compaction: Compaction.Never,
  toolset: Toolset {{policy: ToolApprovalPolicy.Default, tools: {}}},
}}
{workflow}"#,
        json!(tools)
    );
    compile(&source).unwrap_or_else(|error| panic!("{error}: {source}"))
}

/// One agent `worker` that is told to start.
fn worker(tools: &[&str]) -> Value {
    program(
        tools,
        r#"compile_graph(source("task", "Start") >>> agent<String, TextAnswer>("worker", config))"#,
    )
}

fn call(id: &str, name: &str) -> Value {
    json!({"id": id, "name": name, "arguments": {"call": id}})
}

/// The call of the model with this id, on its way to the gate.
fn invoked<'a>(events: &'a [Event], id: &str) -> &'a Event {
    let mut calls = events.iter().filter(|e| e["kind"] == "tool.invoke");
    calls.find(|e| e["args"]["args"]["call"] == id).unwrap()
}

fn answer(host: &Stage, call: &Event, output: &Value) {
    assert!(host.tool_result(call["id"].as_str().unwrap(), output, None));
}

/// The gate has started the workflow, which goes on.
fn started(host: &Stage, call: &Event) {
    let receipt = json!({"status": "executing"});
    assert!(host.tool_result(call["id"].as_str().unwrap(), &receipt, Some("async")));
}

/// Tells the agent how a workflow ended. Whether it still waited for that.
fn ended(host: &Stage, call: &Event, result: Value) -> bool {
    let invocation = &call["invocation"];
    host.deferred_reply(&json!({"id": call["id"], "run_id": invocation["run_id"],
        "node_id": invocation["deferred_input"], "value": result}))
}

fn workflow_result(text: &str) -> Value {
    json!({"run_id": "child", "stopped_by_user": false, "before": "", "text": text, "after": "",
        "output_path": {"present": false, "value": ""}})
}

/// What a model is told in this request, as `role: content`.
fn told(events: &[Event]) -> Vec<String> {
    let messages = provider_request(events)["messages"].as_array().unwrap();
    let text = |message: &Value| {
        let (role, content) = (message["role"].as_str(), message["content"].as_str());
        format!("{}: {}", role.unwrap(), content.unwrap())
    };
    messages.iter().map(text).collect()
}

fn asks_nobody(events: &[Event]) -> bool {
    !events.iter().any(dispatched)
}

#[test]
fn scoped_agents_keep_local_references_inside_each_traversal_worker() {
    let host = Stage::new();
    let graph = program(
        &["mag-apply", "echo"],
        r#"
import nefor.{DynamicList, node_named, traverse, sequence}
let reviewer = agent<String, TextAnswer>("rev/iew", assoc(config, "compaction", Compaction.BeforeFull))
let checks = | | => traverse("items", node_named("review", reviewer))
let plan = source("plan", DynamicList<String> {items: ["rev/iew.llm"]})
compile_graph(plan >>> sequence([node_named("a/b", checks()), node_named("a", node_named("b", checks()))]))
"#,
    );
    host.start("review", &graph);
    let events = host.drain();
    let requests: Vec<_> = events.iter().filter(|e| e["kind"] == ASKED).collect();
    assert_eq!(requests.len(), 2);
    assert_ne!(
        requests[0]["conversation_id"],
        requests[1]["conversation_id"]
    );
    for request in &requests {
        assert_eq!(request["messages"][0]["content"], "rev/iew.llm");
        host.say(request, "done");
    }
    host.drain();
    let ok = json!({"items": [{"constructor":"Ok", "value":"done"}]});
    assert_eq!(host.result("review")["value"], json!([ok, ok]));
}

#[test]
fn sharing_a_traversal_shares_its_trigger_and_collector() {
    let host = Stage::new();
    let graph = program(
        &["mag-apply", "echo"],
        r#"
import nefor.{DynamicList, node_named, traverse, sequence}
let reviewer = agent<String, TextAnswer>("review", config)
let checks = traverse("items/items", reviewer)
let plan = source("plan", DynamicList<String> {items: ["patch"]})
compile_graph(plan >>> sequence([node_named("items/items", checks), node_named("other", checks)]))
"#,
    );
    let operations = graph["program"]["operations"].as_array().unwrap();
    assert_eq!(operations.len(), 1);
    assert_eq!(operations[0]["id"], "items~1items");
    host.start("review", &graph);
    let events = host.drain();
    let requests: Vec<_> = events.iter().filter(|e| e["kind"] == ASKED).collect();
    assert_eq!(requests.len(), 1);
    host.say(requests[0], "done");
    host.drain();
    let ok = json!({"items": [{"constructor":"Ok", "value":"done"}]});
    assert_eq!(host.result("review")["value"], json!([ok, ok]));
}

#[test]
fn an_agent_hears_only_of_the_workflows_it_started() {
    let host = Stage::new();
    let graph = program(
        &["mag-apply", "echo"],
        r#"
import nefor.{node_named}
let worker = node_named("outer", agent<String, TextAnswer>("rev/iew", config))
compile_graph(source("task", "Start") >>> worker)"#,
    );
    let start = |run: &str| {
        host.start(run, &graph);
        let calls = json!([call("apply", "mag-apply"), call("echo", "echo")]);
        host.call(provider_request(&host.drain()), calls);
        let events = host.drain();
        // Only this tool can have a result later.
        let echo = invoked(&events, "echo");
        assert!(echo["invocation"].get("deferred_input").is_none());
        answer(&host, echo, &json!("echo"));
        invoked(&events, "apply").clone()
    };
    let (a, b) = (start("a"), start("b"));
    // The workflow can end before the agent knows that it has started.
    assert!(ended(&host, &b, workflow_result("B finished")));
    assert!(asks_nobody(&host.drain()));
    started(&host, &a);
    let first = host.drain();
    assert_eq!(first.iter().filter(|e| dispatched(e)).count(), 1);
    let receipt = r#"tool: {"status":"executing"}"#;
    assert_eq!(told(&first), [receipt, "tool: echo"]);
    started(&host, &b);
    let expected = [receipt, "tool: echo", "user: B finished"];
    assert_eq!(told(&host.drain()), expected);

    host.kill("a");
    host.drain();
    assert!(!ended(&host, &a, workflow_result("after the end")));
}

#[test]
fn an_answer_counts_once_all_workflows_have_ended() {
    let host = Stage::new();
    host.start("run", &worker(&["mag-apply", "echo"]));
    let calls = json!([
        call("early", "mag-apply"),
        call("late", "mag-apply"),
        call("slow", "echo")
    ]);
    host.call(provider_request(&host.drain()), calls);
    let events = host.drain();
    let (early, late) = (invoked(&events, "early"), invoked(&events, "late"));
    started(&host, early);
    started(&host, late);
    assert!(ended(&host, early, workflow_result("Early result")));
    assert!(asks_nobody(&host.drain()));
    answer(&host, invoked(&events, "slow"), &json!("slow"));

    let round = host.drain();
    assert_eq!(told(&round)[3], "user: Early result");
    host.say(provider_request(&round), "Provisional");
    assert!(asks_nobody(&host.drain()));
    assert!(!host.has_ended("run"));

    assert!(ended(&host, late, workflow_result("Late result")));
    let woken = host.drain();
    assert_eq!(told(&woken), ["user: Late result"]);
    host.say(provider_request(&woken), "Final");
    host.drain();
    let result = json!({"constructor": "Ok", "value": "Final"});
    assert_eq!(host.result("run")["value"], result);
}

/// Such as which skills the project has.
#[test]
fn an_agent_is_told_once_about_a_project_that_it_works_in() {
    let host = Stage::new();
    host.start("run", &worker(&["read"]));
    host.call(
        provider_request(&host.drain()),
        json!([call("a", "read"), call("b", "read")]),
    );
    let events = host.drain();
    let read = |events: &[Event], id: &str| {
        let call = invoked(events, id);
        let entered = json!({"kind": "tool.action_scope_entered", "root": "/project",
            "invocation": call["invocation"]});
        host.act("tool-gate", &entered);
        answer(&host, call, &json!(format!("text of {id}")));
    };
    read(&events, "b");
    read(&events, "a");
    let events = host.drain();
    let notice = "system: Skills of /project";
    assert_eq!(
        told(&events),
        ["tool: text of a", "tool: text of b", notice]
    );
    host.call(provider_request(&events), json!([call("c", "read")]));
    read(&host.drain(), "c");
    assert_eq!(told(&host.drain()), ["tool: text of c"]);
}

/// The person says something while the model writes its answer.
#[test]
fn what_is_said_during_the_answer_makes_another_round() {
    let host = Stage::new();
    let program = program(
        &[],
        r#"
import nefor.{*>, ShellScriptParams, Timeout, script}
import nefor.agent as parts
import nefor.artifact.{compile}
import nefor.graph.{graph, output}
import nefor.graph.named.{edge, input_alternative, subgraph, whole_output}
import nefor.nudges.{NudgesConfig, Said}
type Ended = Final(TextAnswer) | Failed(nefor.Failure) | Cancelled(Unit)
let reader = parts.agent_with_ports("worker", config, NudgesConfig {waits_for_workflows: true})
let task = source("task", "Start")
let later = script("later", ShellScriptParams {script: "", cwd: ".", timeout: Timeout.Seconds(30)}) *>
  source("hint", Said {text: "And be brief.", submission_ids: []})
let ended = output<Ended>("ended")
let ways = ["Final", "Failed", "Cancelled"]
let end = subgraph(ended, map(|way| => input_alternative(way, ended, way), ways), [])
compile(graph(concat([
  edge(subgraph(task, [], [whole_output("text", task)]), "text", reader, "Prompt"),
  edge(subgraph(later, [], [whole_output("said", later)]), "said", reader, "Nudge"),
], map(|way| => edge(reader, way, end, way), ways))))"#,
    );
    host.start("run", &program);
    let events = host.drain();
    let nothing = json!({"stdout": "", "stderr": "", "termination": {"kind": "code", "code": 0}});
    assert!(host.finish_shell(shell_step(&events, None), &nothing));
    assert!(asks_nobody(&host.drain()));
    host.say(provider_request(&events), "A long answer.");
    let round = host.drain();
    assert_eq!(told(&round), ["user: And be brief."]);
    host.say(provider_request(&round), "Short.");
    host.drain();
    let result = json!({"constructor": "Final", "value": "Short."});
    assert_eq!(host.result("run")["value"], result);
}

/// Of what a request can hold, all results that go into it get a part, and the model is told
/// where the rest is.
#[test]
fn results_of_tools_and_workflows_share_the_room_of_a_request() {
    let host = Stage::new();
    host.start("run", &worker(&["mag-apply", "echo"]));
    let names = ["first", "second", "third"];
    let mut calls: Vec<_> = names.map(|name| call(name, "mag-apply")).to_vec();
    calls.push(call("ordinary", "echo"));
    host.call(provider_request(&host.drain()), json!(calls));
    let events = host.drain();

    let bodies = names.map(|name| format!("{name}:{}:end-{name}", "⛰é🙂".repeat(5000)));
    let path = host.data.path().join("first.output");
    std::fs::write(&path, &bodies[0]).unwrap();
    for (name, body) in names.iter().zip(&bodies) {
        let mut result = workflow_result(body);
        result["before"] = json!("--- output ---\n");
        result["after"] = json!("\n--- end ---");
        if *name == "first" {
            result["output_path"] = json!({"present": true, "value": path});
        }
        started(&host, invoked(&events, name));
        assert!(ended(&host, invoked(&events, name), result));
    }
    let tool = "tool:".to_owned() + &"λ🙂".repeat(8000);
    answer(&host, invoked(&events, "ordinary"), &json!(tool));

    let round = host.drain();
    let told = told(&round);
    let (tools, workflows) = told.split_at(4);
    let mut used: usize = tools.iter().map(|text| text.len() - "tool: ".len()).sum();
    let of_tool = tools[3].strip_prefix("tool: ").unwrap();
    check_ends(of_tool, &tool, None);
    for (i, text) in workflows.iter().enumerate() {
        let text = text.strip_prefix("user: --- output ---\n").unwrap();
        let text = text.strip_suffix("\n--- end ---").unwrap();
        check_ends(text, &bodies[i], (i == 0).then_some(path.as_path()));
        assert!(text.len() < 32 * 1024);
        used += text.len();
    }
    assert!((95 * 1024..=96 * 1024).contains(&used), "used {used} bytes");
}

/// `text` has the two ends of `whole`, and between them says which bytes are left out.
fn check_ends(text: &str, whole: &str, path: Option<&std::path::Path>) {
    let cut = |text: &'_ str, at: &str| -> (String, String) {
        let (before, after) = text.split_once(at).unwrap();
        (before.to_owned(), after.to_owned())
    };
    let (head, rest) = cut(text, "\n\n[output truncated: original ");
    let (size, rest) = cut(&rest, " bytes; omitted ");
    let (count, rest) = cut(&rest, " bytes at zero-based half-open range [");
    let (start, rest) = cut(&rest, ", ");
    let (end, rest) = cut(&rest, "). ");
    let (location, tail) = cut(&rest, "]\n\n");
    let [size, count, start, end] = [size, count, start, end].map(|n| n.parse::<usize>().unwrap());
    assert_eq!((size, count), (whole.len(), end - start));
    assert_eq!((&*head, &*tail), (&whole[..start], &whole[end..]));
    let expected = match path {
        Some(path) => format!("Full output: {}", path.display()),
        None => "Full output is unavailable (no persisted output path).".to_owned(),
    };
    assert_eq!(location, expected);
}

fn interrupt(host: &Stage) {
    let interrupt = json!({"kind": "mag.interrupt_run", "run_id": "run"});
    host.step("test", &interrupt);
}

fn ids(events: &[Event], kind: &str) -> Vec<Value> {
    let events = events.iter().filter(|e| e["kind"] == kind);
    events.map(|e| e["id"].clone()).collect()
}

#[test]
fn a_cancelled_turn_ends_when_its_tools_have_and_asks_the_model_no_more() {
    let host = Stage::new();
    host.start("run", &worker(&["echo"]));
    let calls = ["first", "second", "third"].map(|id| call(id, "echo"));
    host.call(provider_request(&host.drain()), json!(calls));
    let events = host.drain();
    let id = |call| invoked(&events, call)["id"].clone();
    answer(
        &host,
        invoked(&events, "second"),
        &json!("before the cancel"),
    );
    interrupt(&host);
    let mut cancelled = ids(&host.drain(), "tool.cancel");
    let mut expected = [id("first"), id("third")];
    cancelled.sort_by_key(Value::to_string);
    expected.sort_by_key(Value::to_string);
    assert_eq!(cancelled, expected);

    answer(&host, invoked(&events, "third"), &json!("ended third"));
    assert!(asks_nobody(&host.drain()));
    assert!(!host.has_ended("run"));
    answer(&host, invoked(&events, "first"), &json!("ended first"));
    assert!(asks_nobody(&host.drain()));
    let error = json!({"constructor": "Cancelled", "value": null});
    let result = json!({"constructor": "Error", "value": error});
    assert_eq!(host.result("run")["value"], result);
}

#[test]
fn a_killed_workflow_kills_the_tools_of_its_agents() {
    let host = Stage::new();
    host.start("run", &worker(&["echo"]));
    host.call(provider_request(&host.drain()), json!([call("a", "echo")]));
    let events = host.drain();
    host.kill("run");
    let killed = host.drain();
    assert_eq!(
        ids(&killed, "tool.kill"),
        [invoked(&events, "a")["id"].clone()]
    );
    assert!(asks_nobody(&killed));
}

/// Calls that can't be read count only when there are many in a row.
#[test]
fn an_agent_may_go_on_after_some_unreadable_calls() {
    let host = Stage::new();
    host.start("run", &worker(&["echo"]));
    let unreadable = json!([{"id": "a", "name": "echo", "arguments": "{ call = "}]);
    for _ in 0..2 {
        for _ in 0..4 {
            host.call(provider_request(&host.drain()), unreadable.clone());
        }
        let request = host.drain();
        assert!(told(&request)[0].contains("aren't a JSON object"));
        host.call(provider_request(&request), json!([call("b", "echo")]));
        answer(&host, tool_invoke(&host.drain(), "echo"), &json!("echo"));
    }
    host.say(provider_request(&host.drain()), "Done");
    host.drain();
    let result = json!({"constructor": "Ok", "value": "Done"});
    assert_eq!(host.result("run")["value"], result);
}

/// A task and an answer that aren't text: the first is told with its type, and the second is
/// a file that is checked.
#[test]
fn values_go_in_and_out_of_an_agent_with_their_types() {
    let answers = [
        (r#"{"constructor": "Missing", "value": "the notes"}"#, true),
        (
            r#"{"constructor": "Found", "value": [{"file": "a", "lines": 2}]}"#,
            true,
        ),
        (
            r#"{"constructor": "Found", "value": [{"file": "a"}]}"#,
            false,
        ),
        (r#"{"constructor": "Lost", "value": "the notes"}"#, false),
        ("the notes", false),
    ];
    let program = program(
        &["read"],
        r#"
type Notes {folder: String, `limit`: Int}
type Place {file: String, lines: Int}
type Answer = Found(List<Place>) | Missing(String)
let notes = source("task", Notes {folder: "notes", `limit`: 3})
compile_graph(notes >>> agent<Notes, Answer>("worker", config))"#,
    );
    for (i, (text, fits)) in answers.into_iter().enumerate() {
        let host = Stage::new();
        let run = format!("run-{i}");
        host.start(&run, &program);
        let events = host.drain();
        let request = provider_request(&events);
        assert_eq!(request["tools"], json!(["read", "write_file"]));
        let prompt = request["messages"][0]["content"].as_str().unwrap();
        assert!(prompt.contains(r#""folder":"notes""#), "{prompt}");
        assert!(prompt.contains("mag_type"), "{prompt}");
        assert!(prompt.contains(r#""Missing""#), "{prompt}");
        let folder = host.data.path().join(&run).join("worker");
        let file = folder.join("answer.json");
        assert!(prompt.contains(file.to_str().unwrap()), "{prompt}");

        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(file, text).unwrap();
        host.say(request, "Finished.");
        let events = host.drain();
        if !fits {
            let told = told(&events).remove(0);
            assert!(told.contains("isn't a value of the type"), "{told}");
            host.say(provider_request(&events), "I am sure.");
            host.drain();
            let result = host.result(&run)["value"].clone();
            assert_eq!(result["constructor"], "Error");
            assert_eq!(result["value"]["constructor"], "AnswerDoesNotFit");
            continue;
        }
        let answer: Value = serde_json::from_str(text).unwrap();
        let result = json!({"constructor": "Ok", "value": answer});
        assert_eq!(host.result(&run)["value"], result);
    }
}

/// The requests among `events`, each with the agent that sends it.
fn requests(events: &[Event]) -> Vec<(&str, &Event)> {
    let requests = events.iter().filter(|e| e["kind"] == ASKED);
    let agent = |request: &'_ Event| request["conversation_id"].as_str().unwrap().to_owned();
    requests
        .map(|request| {
            let known = ["first", "second", "summary"];
            let conversation = agent(request);
            let name = known.into_iter().find(|name| conversation.contains(name));
            (name.unwrap(), request)
        })
        .collect()
}

/// Agents that work side by side can have calls with the same id.
#[test]
fn agents_side_by_side_keep_to_their_own_and_their_answers_to_the_order_of_the_list() {
    let host = Stage::new();
    let program = program(
        &["echo"],
        r#"
import nefor.{Node, sequence}
let reader: fn(String) -> Node<String, Result<AgentError, TextAnswer>> = |id| => agent<String, TextAnswer>(id, config)
let summary = agent<List<Result<AgentError, TextAnswer>>, TextAnswer>("summary", config)
compile_graph(source("task", "Start") >>> sequence([reader("first"), reader("second")]) >>> summary)"#,
    );
    host.start("run", &program);
    let events = host.drain();
    let asked = requests(&events);
    assert_eq!(
        asked.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        ["first", "second"]
    );
    for (name, request) in &asked {
        let same_id = json!([{"id": "call", "name": "echo", "arguments": {"call": name}}]);
        host.call(request, same_id);
    }
    let events = host.drain();
    for name in ["second", "first"] {
        answer(
            &host,
            invoked(&events, name),
            &json!(format!("for the {name}")),
        );
        let events = host.drain();
        assert_eq!(told(&events), [format!("tool: for the {name}")]);
        let (agent, request) = requests(&events)[0];
        assert_eq!(agent, name);
        host.say(request, &format!("The {name} is done."));
    }

    let events = host.drain();
    let told = told(&events).remove(0);
    let (first, second) = (told.find("The first"), told.find("The second"));
    assert!(first.is_some() && first < second, "{told}");
}

#[test]
fn the_first_result_ends_the_run_and_the_agent_that_is_still_at_work() {
    let host = Stage::new();
    let program = program(
        &[],
        r#"
import nefor.artifact.{compile}
import nefor.graph.{graph, edge, output}
let task = source("task", "Start")
let first = agent<String, TextAnswer>("first", config)
let second = agent<String, TextAnswer>("second", config)
let result = output<Result<AgentError, TextAnswer>>("result")
compile(graph([
  edge(task, first), edge(task, second), edge(first, result), edge(second, result),
]))"#,
    );
    host.start("run", &program);
    let events = host.drain();
    let asked = requests(&events);
    host.say(asked[1].1, "Done");
    let events = host.drain();
    let result = json!({"constructor": "Ok", "value": "Done"});
    assert_eq!(host.result("run")["value"], result);
    let cancelled = events
        .iter()
        .find(|e| e["kind"] == "conversation.provider.cancel");
    assert_eq!(cancelled.unwrap()["request_id"], asked[0].1["request_id"]);
    let late = json!({"role": "assistant", "content": "Late", "tool_calls": []});
    assert!(!host.provider_says(asked[0].1, "completed", late));
}

#[test]
fn an_agent_can_go_on_with_the_failure_of_another() {
    let host = Stage::new();
    let program = program(
        &[],
        r#"
let first = agent<String, TextAnswer>("first", config)
let second = agent<Result<AgentError, TextAnswer>, TextAnswer>("second", config)
compile_graph(source("task", "Start") >>> first >>> second)"#,
    );
    host.start("run", &program);
    let events = host.drain();
    assert!(host.provider_says(provider_request(&events), "failed", json!("out of credits")));
    let events = host.drain();
    let told = told(&events).remove(0);
    assert!(
        told.contains("Failed") && told.contains("out of credits"),
        "{told}"
    );
    host.say(provider_request(&events), "Then without it.");
    host.drain();
    let result = json!({"constructor": "Ok", "value": "Then without it."});
    assert_eq!(host.result("run")["value"], result);
}
