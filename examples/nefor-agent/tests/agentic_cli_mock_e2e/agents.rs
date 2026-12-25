//! The agents of workflows, from the call that starts the workflow to its result.

use super::{
    deadline,
    nefor::{all_end, Nefor, Seen},
};
use serde_json::{json, Value};

/// A nefor whose lead starts a workflow with one agent of `config`. The agent's answer is an
/// `answer`, and its model is `model`: a Lua function of the messages it gets.
pub(super) fn with_agent(answer: &str, model: &str) -> Nefor {
    with_workflow(
        &format!(
            r#"compile_graph(source("task", "Read the notes.") >>> agent<String, {answer}>("reader", config))"#
        ),
        model,
    )
}

pub(super) fn with_workflow(workflow: &str, model: &str) -> Nefor {
    let provider = include_str!("agents_provider.lua");
    let nefor = Nefor::new(&format!("local function AGENT{model}\nend\n{provider}"));
    let header = r#"
import agents.{AgentConfig, agent}
import nefor.{>>>, TextAnswer, compile_graph, general_tools, read_only_tools, source}

type Finding {file: String, lines: Int}
let config = AgentConfig {system: "AGENT UNDER TEST", toolset: read_only_tools}
"#;
    nefor.write("workflow.mag", &format!("{header}{workflow}\n"));
    nefor
}

pub(super) struct Run {
    /// Every request of the agent's model.
    pub(super) requests: Vec<Value>,
    /// What was on the bus.
    saved: Vec<Value>,
}

pub(super) fn run(nefor: &Nefor) -> Run {
    run_in("auto", nefor)
}

fn run_in(mode: &str, nefor: &Nefor) -> Run {
    let seen = nefor.exec(&["--one-shot", "--json", "--permission-mode", mode, "go"]);
    println!("{}", seen.answer());
    left_by(nefor, &seen)
}

fn left_by(nefor: &Nefor, seen: &Seen) -> Run {
    let requests = nefor.read("requests.jsonl");
    let requests = requests
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    Run {
        requests: requests.collect(),
        saved: nefor.saved(&seen.session()),
    }
}

impl Run {
    pub(super) fn of_kind(&self, kind: &str) -> Vec<&Value> {
        let saved = self.saved.iter();
        saved.filter(|body| body["kind"] == kind).collect()
    }

    /// How the last workflow ended that isn't the lead's own.
    fn ended(&self) -> &Value {
        let mut ended = self.of_kind("mag.run_result").into_iter();
        let is_workflow = |body: &&Value| body["run_id"].as_str().unwrap().starts_with("mag-run-");
        ended.rfind(is_workflow).unwrap()
    }

    pub(super) fn result(&self) -> &Value {
        &self.ended()["result"]["value"]
    }
}

pub(super) fn roles(messages: &Value) -> Vec<&str> {
    let messages = messages.as_array().unwrap().iter();
    messages
        .map(|message| message["role"].as_str().unwrap())
        .collect()
}

pub(super) fn last(messages: &Value) -> &str {
    let messages = messages.as_array().unwrap();
    messages.last().unwrap()["content"].as_str().unwrap()
}

#[test]
fn an_agent_reads_what_its_tools_returned_also_when_some_failed() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_agent(
        "TextAnswer",
        r#"(messages, mock)
  if messages[#messages].role == "tool" then return mock.text("Done.") end
  return mock.tool_calls {
    { id = "a", name = "read_file", arguments = { path = "missing.txt" } },
    { id = "b", name = "read_file", arguments = { path = "notes.txt" } },
    { id = "c", name = "read_file", arguments = "{ path = " },
    { id = "d", name = "write_file", arguments = { path = "notes.txt", content = "" } },
  }"#,
    );
    nefor.write("notes.txt", "one\ntwo\n");
    let run = run(&nefor);
    assert_eq!(
        *run.result(),
        json!({"constructor": "Ok", "value": "Done."})
    );
    assert_eq!(run.requests.len(), 2);
    assert_eq!(roles(&run.requests[0]), ["system", "user"]);
    let again = &run.requests[1];
    assert_eq!(
        roles(again),
        [
            "system",
            "user",
            "assistant",
            "tool",
            "tool",
            "tool",
            "tool"
        ]
    );
    for (place, call, content) in [
        (3, "a", "[tool error] file not found: missing.txt"),
        (4, "b", "one\ntwo\n"),
        (
            5,
            "c",
            "[tool error] The arguments aren't a JSON object, so",
        ),
        (6, "d", "[tool error] unknown tool `write_file`"),
    ] {
        assert_eq!(again[place]["tool_call_id"], call);
        let said = again[place]["content"].as_str().unwrap();
        assert!(said.starts_with(content), "{said}");
    }
    assert_eq!(nefor.read("notes.txt"), "one\ntwo\n");
}

#[test]
fn a_request_that_fails_is_the_result() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_agent(
        "TextAnswer",
        r#"(_, mock) return mock.error("no credit left")"#,
    );
    let run = run(&nefor);
    assert_eq!(run.result()["constructor"], "Error");
    let error = json!({"code": "provider_failed", "message": "no credit left"});
    assert_eq!(
        run.result()["value"],
        json!({"constructor": "Failed", "value": error})
    );
}

#[test]
fn what_comes_during_a_turn_goes_with_the_next_results() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_workflow(
        r#"
import core.types.{Option}
import nefor.{Compaction, Failure, FixedModel, Model}
import nefor.agent as parts
import nefor.artifact.{compile}
import nefor.graph.{add_edges, output}
import nefor.graph.named.{edge, input_alternative, subgraph, whole_output}
import nefor.nudges.{NudgesConfig, Said}

let task = source("task", "Read the notes.")
let hint = source("hint", Said {text: "They are in notes.txt.", submission_ids: []})
let reader = parts.agent_with_ports("reader", parts.AgentConfig {
  model: Model.Fixed(FixedModel {provider: "mock-plugin", model: "written-down", reasoning_effort: Option.None}),
  role: Option.None, system: "AGENT UNDER TEST", toolset: read_only_tools, corrections: 0, compaction: Compaction.Never,
}, NudgesConfig {waits_for_workflows: true})
type Ended = Final(TextAnswer) | Failed(Failure) | Cancelled(Unit)
let ended = output<Ended>("ended")
let ways = ["Final", "Failed", "Cancelled"]
let end = subgraph(ended, map(|way| => input_alternative(way, ended, way), ways), [])
compile(|graph| => add_edges(graph, concat([
  edge(subgraph(task, [], [whole_output("text", task)]), "text", reader, "Prompt"),
  edge(subgraph(hint, [], [whole_output("said", hint)]), "said", reader, "Nudge"),
], map(|way| => edge(reader, way, end, way), ways))))"#,
        r#"(messages, mock)
  if #messages > 2 then return mock.text("Done.") end
  return mock.tool_call("read_file", { path = "notes.txt" }, { delay_ms = 300 })"#,
    );
    nefor.write("notes.txt", "one\n");
    let run = run(&nefor);
    assert_eq!(
        *run.result(),
        json!({"constructor": "Final", "value": "Done."})
    );
    assert_eq!(run.requests.len(), 2);
    assert_eq!(roles(&run.requests[0]), ["system", "user"]);
    assert_eq!(
        roles(&run.requests[1]),
        ["system", "user", "assistant", "tool", "user"]
    );
}

/// The agent's model works on its request until somebody stops it.
const NEVER_ANSWERS: &str = r#"(_, mock) mock.sleep(600000) return mock.text("Too late.")"#;

#[test]
fn a_stopped_workflow_ends_its_request_and_its_conversation() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_agent("TextAnswer", NEVER_ANSWERS);
    nefor.write("stop.txt", "");
    let run = run(&nefor);
    assert_eq!(run.ended()["status"], "killed");
    let opened = run.of_kind("conversation.opened");
    let ended = run.of_kind("workflow.ended");
    assert_eq!((opened.len(), ended.len()), (1, 1));
    assert_eq!(opened[0]["run_id"], ended[0]["run_id"]);
    let asked = run.of_kind("conversation.provider.invoke");
    let asked = asked.iter().find(|asked| asked["messages"].is_array());
    let cancelled = run.of_kind("conversation.provider.cancel");
    assert_eq!(cancelled.len(), 1);
    assert_eq!(cancelled[0]["request_id"], asked.unwrap()["request_id"]);
}

/// Both of its calls run at that moment. They end with it, and nobody hears of them.
#[test]
fn an_agent_can_be_killed_while_two_of_its_calls_run() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_workflow(
        r#"
let free = assoc(config, "toolset", general_tools)
compile_graph(source("task", "Read the notes.") >>> agent<String, TextAnswer>("reader", free))"#,
        r#"(_, mock)
  local function sleeps(name)
    return { id = name, name = "mag-apply", arguments = { file = name .. ".mag", content = ([=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("sleep", ShellScriptParams {
  script: "echo $$ > NAME; exec sleep 600", cwd: ".", timeout: Timeout.Seconds(600),
}))
]=]):gsub("NAME", name) } }
  end
  return mock.tool_calls { sleeps("first"), sleeps("second") }"#,
    );
    nefor.write("stop.txt", "first second");
    let seen = nefor.exec(&["--one-shot", "--json", "--permission-mode", "yolo", "go"]);
    // The lead's request fails, because workflows were stopped that belong to it.
    assert_eq!(seen.turn()["error"]["message"], "interrupted by user");
    let run = left_by(&nefor, &seen);
    all_end(["first", "second"].map(|name| nefor.read(name).trim().parse().unwrap()));
    assert_eq!(run.requests.len(), 1);
    assert_eq!(run.of_kind("workflow.ended").len(), 3);
    let started = run.of_kind("mag.run_started").len();
    assert_eq!(run.of_kind("mag.run_result").len(), started);
}

/// As Escape does with the lead's turn. A workflow is always stopped as a whole.
#[test]
fn a_cancelled_turn_is_no_failure() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_agent("TextAnswer", NEVER_ANSWERS);
    nefor.hook(
        r#"
return function(phase, value)
  if phase ~= "session-opening" then return value end
  local emit_as = require("core.envelope").emit_as
  nefor.bus.on_event("conversation.provider.invoke", function(entry)
    local body = nefor.json.decode(entry.payload).body
    if not body.messages then return end
    emit_as("test", "mag", { kind = "mag.interrupt_run", run_id = body.invocation.run_id })
  end)
  return value
end"#,
    );
    let run = run(&nefor);
    let error = json!({"constructor": "Cancelled", "value": null});
    assert_eq!(
        *run.result(),
        json!({"constructor": "Error", "value": error})
    );
}

/// Its first answer doesn't count, and it hears as much of a long result as fits.
#[test]
fn an_agent_waits_for_the_workflow_it_started() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_workflow(
        r#"
let free = assoc(config, "toolset", general_tools)
compile_graph(source("task", "Read the notes.") >>> agent<String, TextAnswer>("reader", free))"#,
        r#"(messages, mock)
  local last = messages[#messages]
  if last.role == "tool" then return mock.text("Not yet.") end
  if last.content:find("[mag_run(", 1, true) == 1 then return mock.text("Done.") end
  return mock.tool_call("mag-apply", { file = "child.mag", content = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("child", ShellScriptParams {
  script: "until test -f release; do sleep 0.05; done; head -c 100000 /dev/zero | tr '\\000' x; echo the end",
  cwd: ".", timeout: Timeout.Seconds(30),
}))
]=] })"#,
    );
    // The child ends only once the first answer has been put aside: that is what the third
    // firing of the node is for, after the task and the result of the call.
    nefor.hook(
        r#"
return function(phase, value)
  if phase ~= "session-opening" then return value end
  local answered = 0
  nefor.bus.on_event("mag.actor_idle", function(entry)
    if not nefor.json.decode(entry.payload).body.id:find("%.nudges$") then return end
    answered = answered + 1
    if answered == 3 then assert(io.open("release", "w")):close() end
  end)
  return value
end"#,
    );
    let run = run_in("yolo", &nefor);
    assert_eq!(
        *run.result(),
        json!({"constructor": "Ok", "value": "Done."})
    );
    let told = &run.requests[2];
    assert_eq!(
        roles(told),
        ["system", "user", "assistant", "tool", "assistant", "user"]
    );
    let told = last(told);
    assert!(told.len() < 50_000, "{}", told.len());
    assert!(told.contains("the end"), "{told}");
    let (_, path) = told.split_once("Full output: ").unwrap();
    let whole = nefor.read(path.split_once(']').unwrap().0);
    assert!(whole.contains(&("x".repeat(100_000) + "the end")));
}

/// The agent may change only its own file, although its tools are for reading.
#[test]
fn a_typed_answer_is_a_file_that_the_agent_corrects_until_it_fits() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_agent(
        "Finding",
        r#"(messages, mock)
  local path = messages[2].content:match("with `write_file`:\n\n    ([^\n]+)")
  local step = 0
  for _, message in ipairs(messages) do if message.role == "assistant" then step = step + 1 end end
  local function write(arguments)
    arguments.path = arguments.path or path
    return mock.tool_call("write_file", arguments)
  end
  if step == 0 then return mock.text("It has two lines.") end
  if step == 1 then return write { path = "notes.txt", new_string = "mine" } end
  if step == 2 then return write { new_string = '{"file": "notes.txt", "lines": "two"}' } end
  if step == 4 then return write { old_string = '"two"', new_string = "2" } end
  return mock.text("Finished.")"#,
    );
    nefor.write("notes.txt", "one\ntwo\n");
    let run = run(&nefor);
    let found = json!({"file": "notes.txt", "lines": 2});
    assert_eq!(*run.result(), json!({"constructor": "Ok", "value": found}));
    let told = |request: usize| last(&run.requests[request]);
    assert!(told(0).contains(r#""lines""#), "{}", told(0));
    assert!(told(1).contains("isn't in its file yet"), "{}", told(1));
    assert!(told(2).contains("outside your own folder"), "{}", told(2));
    assert!(told(3).contains("wrote"), "{}", told(3));
    assert!(told(4).contains("lines"), "{}", told(4));
    assert_eq!(run.requests.len(), 6);
    assert_eq!(nefor.read("notes.txt"), "one\ntwo\n");
}

/// Either of them ends the agent, which says why.
#[test]
fn an_agent_does_not_repeat_its_mistakes_for_ever() {
    if deadline::supervise() {
        return;
    }
    for (answer, model, constructor, said) in [
        (
            "TextAnswer",
            r#"(_, mock) return mock.tool_call("read_file", "{ path = ")"#,
            "Failed",
            "invalid arguments",
        ),
        (
            "Finding",
            r#"(_, mock) return mock.text("I am done.")"#,
            "AnswerDoesNotFit",
            "isn't in its file yet",
        ),
    ] {
        let run = run(&with_agent(answer, model));
        assert_eq!(run.result()["constructor"], "Error");
        let error = &run.result()["value"];
        assert_eq!(error["constructor"], constructor);
        assert!(error["value"].to_string().contains(said), "{error}");
    }
}

#[test]
fn a_role_without_a_prompt_fails_the_workflow() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_workflow(
        r#"
import core.types.{Option}
import nefor.{Compaction, Model}
import nefor.agent as parts
let config = parts.AgentConfig {
  model: Model.Profile("current"), role: Option.Some("nobody"), system: "AGENT UNDER TEST",
  toolset: read_only_tools, corrections: 0, compaction: Compaction.Never,
}
compile_graph(source("task", "Read the notes.") >>> parts.agent<String, TextAnswer>("reader", config))"#,
        r#"(_, mock) return mock.text("Done.")"#,
    );
    let seen = nefor.exec(&["--one-shot", "--json", "--permission-mode", "auto", "go"]);
    let error = seen.turn()["error"]["message"].clone();
    assert_eq!(error, r#"there is no prompt for the role "nobody""#);
}

/// The bug is in the config's own Lua code.
#[test]
fn a_bug_in_a_node_fails_the_workflow_and_names_the_step() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_agent("TextAnswer", r#"(_, mock) return mock.text("Done.")"#);
    nefor.hook(
        r#"
return function(phase, value)
  if phase == "composition-start" then
    local answer = require("nefor.provider_protocol").event.kind
    package.loaded["nodes.llm"] = require("nodes.ports") {
      name = "llm", outputs = {}, open = function() end, cancel = function() end, close = function() end,
      input = { Messages = function(node)
        return { ask = { { kind = answer, event = "test", conversation_id = node.id, request_id = "none" } } }
      end },
      hears = { [answer] = function(node) return node.state.nothing.here end },
    }
  end
  return value
end"#,
    );
    let seen = nefor.exec(&["--one-shot", "--json", "--permission-mode", "auto", "go"]);
    let error = seen.turn()["error"]["message"].to_string();
    assert!(error.contains("reader.llm"), "{error}");
    assert!(error.contains("bug in its Lua code"), "{error}");
    assert!(error.contains("nil value (field 'nothing')"), "{error}");
}

/// The same agent, with prompts that come in while its graph runs.
#[test]
fn an_agent_can_be_talked_to_also_after_cancelled_turns() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_workflow(
        "",
        r#"(messages, mock)
  local last = messages[#messages]
  if last.content == "one" then return mock.tool_call("read_file", { path = "notes.txt" }) end
  if last.content == "two" then mock.sleep(600000) end
  if last.content == "four" then return mock.tool_call("mag-apply", { file = "child.mag", content = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("child", ShellScriptParams {
  script: "true", cwd: ".", timeout: Timeout.Seconds(30),
}))
]=] }) end
  return mock.text("I heard " .. last.content)"#,
    );
    nefor.write("notes.txt", "a note");
    nefor.write("chat.mag", include_str!("agents_chat.mag"));
    nefor.write("wait-for-turns.txt", "7");
    nefor.hook(include_str!("agents_host.lua"));
    let run = run(&nefor);
    let ended = nefor.read("outcomes.jsonl");
    let ended = ended.lines().map(|line| {
        let ended: Value = serde_json::from_str(line).unwrap();
        let said = ended["value"].as_str().unwrap_or("").to_owned();
        (ended["constructor"].as_str().unwrap().to_owned(), said)
    });
    let ended: Vec<_> = ended.collect();
    let ended: Vec<_> = ended.iter().map(|(how, said)| (&**how, &**said)).collect();
    let expected = [
        ("Answered", "I heard a note"),
        ("Cancelled", ""),
        ("Answered", "I heard three"),
        ("Cancelled", ""),
        ("Answered", "I heard five"),
        ("Cancelled", ""),
        ("Answered", "I heard seven"),
    ];
    assert_eq!(ended, expected);
    let last_request = run.requests.last().unwrap();
    assert_eq!(
        roles(last_request),
        [
            "system",
            "user",
            "assistant",
            "tool",
            "assistant", // one
            "user",
            "assistant", // two
            "user",
            "assistant", // three
            "user",
            "assistant",
            "tool",
            "assistant", // four
            "user",
            "assistant", // five
            "user",
            "assistant", // six
            "user",      // seven
        ]
    );
    // The call that was running when the turn was cancelled has a result too.
    let result = last_request[11]["content"].as_str().unwrap();
    assert!(result.contains(r#""status":"completed""#), "{result}");
    for (place, said) in [(13, "five"), (15, "six")] {
        assert_eq!(last_request[place]["content"], said);
    }
    for stopped in [6, 12, 16] {
        assert_eq!(last_request[stopped]["content"], "[interrupted by user]");
    }
}
