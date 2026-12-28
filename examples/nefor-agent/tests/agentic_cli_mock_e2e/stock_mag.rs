//! What happens to a workflow of the library's own nodes, from the call to the result.

use super::{deadline, nefor::Nefor};
use serde_json::{json, Value};

/// Writes to a file who said what, for the kinds of messages that these tests look at.
const TRACE: &str = r#"
local kinds = {}
for _, kind in ipairs {
  "action.request", "action.result", "graph.node.done", "graph.node.process_exec",
  "lead-workflow.tool.invoke", "lead-workflow.tool.prepare", "mag.execute", "tool.prepared",
} do kinds[kind] = true end
return function(phase, value)
  if phase ~= "session-opening" then return value end
  nefor.bus.on_event("*", function(entry)
    local env = nefor.json.decode(entry.payload or "")
    local body = type(env) == "table" and env.body
    if type(body) ~= "table" or not kinds[body.kind] then return end
    local file = assert(io.open("trace.jsonl", "a"))
    file:write(nefor.json.encode({ from = env.from, body = body }), "\n")
    file:close()
  end)
  return value
end"#;

fn apply(argv: Value) -> (String, Vec<Value>) {
    let program = r#"import nefor.{ProcessExecParams, Timeout, compile_graph, exec}
let command = exec("probe", ProcessExecParams {
  argv: __ARGV__, cwd: ".", timeout: Timeout.Seconds(5),
})
compile_graph(command)
"#;
    apply_program(&program.replace("__ARGV__", &argv.to_string()), "auto")
}

fn apply_program(program: &str, mode: &str) -> (String, Vec<Value>) {
    let nefor = Nefor::new(
        &r#"
local mock = require("libs.mock-provider")
local program = [=[
__PROGRAM__
]=]
return { respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "user" and last.content == "probe" then
    return mock.tool_call("mag-apply", {file="probe.mag", content=program})
  end
  local text = type(last.content) == "string" and last.content or nefor.json.encode(last.content)
  if last.name == "mag-apply" then
    if text:match('"status"%s*:%s*"executing"') then return mock.text("Submitted.") end
    return mock.text(text)
  end
  if last.role == "user" and text:find("[mag_run(", 1, true) then
    return mock.text(text)
  end
  return mock.error("Unexpected request after mag-apply")
end }
"#
        .replace("__PROGRAM__", program),
    );
    nefor.hook(TRACE);
    nefor.write("sample.txt", "haystack\n");
    let seen = nefor.exec(&["--one-shot", "--json", "--permission-mode", mode, "probe"]);
    let answer = seen.answer();
    let events = nefor
        .read("trace.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (answer, events)
}

/// The run and the result of a workflow, whether the call of `mag-apply` had it or a later
/// message did.
pub(super) fn completed(answer: &str) -> (String, Value) {
    if let Some((header, output)) = answer.split_once("--- output ---\n") {
        assert!(header.contains("[mag_run("), "{header}");
        let id = header
            .split_once("run_id=")
            .unwrap()
            .1
            .split_once(") result]")
            .unwrap()
            .0;
        let result: Value = serde_json::from_str(output.lines().next().unwrap()).unwrap();
        return (id.to_owned(), result);
    }
    let receipt: Value = serde_json::from_str(answer).unwrap_or_else(|_| panic!("{answer}"));
    assert_eq!(receipt["status"], "completed", "{receipt}");
    (
        receipt["run_id"].as_str().unwrap().to_owned(),
        receipt["result"].clone(),
    )
}

fn one(events: &[Value], kind: &str, matches: impl Fn(&Value) -> bool) -> usize {
    let mut found = events.iter().enumerate().filter(|(_, row)| {
        let body = &row["body"];
        body["kind"] == kind && matches(body)
    });
    let (index, _) = found.next().unwrap_or_else(|| panic!("missing {kind}"));
    assert!(found.next().is_none(), "duplicate {kind}");
    index
}

fn assessment(events: &[Value], decision: &str) -> usize {
    let prepare = one(events, "lead-workflow.tool.prepare", |b| {
        b["name"] == "mag-apply"
    });
    let id = events[prepare]["body"]["id"].as_str().unwrap();
    let assessed = one(events, "tool.prepared", |b| b["id"] == id);
    assert!(prepare < assessed);
    assert_eq!(events[assessed]["body"]["decision"], decision);
    assessed
}

#[test]
fn gate_approves_before_process_dispatch_and_a_nonzero_exit_is_a_result() {
    if deadline::supervise() {
        return;
    }
    let argv = json!(["grep", "needle", "sample.txt"]);
    let (answer, events) = apply(argv.clone());
    let (run_id, output) = completed(&answer);
    let body = |i: usize| &events[i]["body"];
    let assessed = assessment(&events, "safe");
    let approved = one(&events, "lead-workflow.tool.invoke", |b| {
        b["name"] == "mag-apply"
    });
    assert_eq!(events[approved]["from"], "tool-gate");
    assert_eq!(body(approved)["id"], body(assessed)["id"]);
    let execute = one(&events, "mag.execute", |b| b["principal"] == "subagent");
    let process = one(&events, "graph.node.process_exec", |_| true);
    let request = one(&events, "action.request", |b| {
        b["operation"] == "process.exec"
    });
    assert!(assessed < approved && approved < execute && execute < process && process < request);
    assert_eq!(events[request]["from"], "mag-actions");
    assert_eq!(body(request)["executor"], "actions");
    assert_eq!(body(request)["args"]["argv"], argv);
    let id = body(request)["id"].as_str().unwrap();
    let exit = one(&events, "action.result", |b| b["id"] == id);
    assert_eq!(events[exit]["from"], "actions");
    assert_eq!(
        body(exit)["output"]["termination"],
        json!({"kind":"code", "code":1})
    );
    assert_eq!(body(exit)["caller"], "mag-actions");
    replay_after_retirement(body(process), body(exit));
    let done = |fire: usize| {
        assert_eq!(body(fire)["run_id"], run_id);
        let node = body(fire)["node_id"].as_str().unwrap();
        let firing = body(fire)["firing_id"].as_str().unwrap();
        one(&events, "graph.node.done", |b| {
            b["run_id"] == run_id && b["node_id"] == node && b["firing_id"] == firing
        })
    };
    let finished = done(process);
    assert!(request < exit && exit < finished);
    let result = json!({
        "stdout":"", "stderr":"",
        "termination":{"constructor":"ProcessExited", "value":{"code":1}}
    });
    assert_eq!(body(finished)["outputs"][0]["value"], result);
    assert_eq!(output["value"], result);
}

#[test]
fn a_timeout_keeps_partial_output_and_the_results_of_parallel_commands() {
    if deadline::supervise() {
        return;
    }
    let program = r#"
import nefor.{Node, ProcessExecParams, ProcessResult, ShellScriptParams, Timeout, compile_graph, exec, script, sequence}
let step: fn(String, String) -> Node<Unit, ProcessResult> = |name, command| => script(name, ShellScriptParams {
  script: command, cwd: ".", timeout: Timeout.Seconds(1),
})
compile_graph(sequence([
  step("one", "printf ok"),
  step("two", "exit 7"),
  exec("slow", ProcessExecParams {
    argv: ["/bin/sh", "-c", "printf partial; printf warning >&2; sleep 30"],
    cwd: ".", timeout: Timeout.Seconds(1),
  }),
  step("four", "exit 124"),
]))
"#;
    let (answer, _) = apply_program(program, "yolo");
    let (_, result) = completed(&answer);
    let exit = |code: i32| json!({"constructor":"ProcessExited", "value":{"code":code}});
    assert_eq!(
        result["value"],
        json!([
            {"stdout":"ok", "stderr":"", "termination":exit(0)},
            {"stdout":"", "stderr":"", "termination":exit(7)},
            {"stdout":"partial", "stderr":"warning",
                "termination":{"constructor":"ProcessTimedOut", "value":{"milliseconds":1000}}},
            {"stdout":"", "stderr":"", "termination":exit(124)}
        ])
    );
    assert!(answer.contains("slow ×1 · timeout 1000ms ×1"), "{answer}");
    assert!(answer.contains("four ×1 · exit 124 ×1"), "{answer}");
}

// Actions removes its waiter on cancellation. Replay the actual firing and
// result at the actor instead of racing native exit against cancellation.
fn replay_after_retirement(fire: &Value, result: &Value) {
    use mlua::LuaSerdeExt;
    let lua = mlua::Lua::new();
    let globals = lua.globals();
    globals
        .set("root", super::nefor::root().display().to_string())
        .unwrap();
    globals.set("fire", lua.to_value(fire).unwrap()).unwrap();
    globals.set("held", lua.to_value(result).unwrap()).unwrap();
    lua.load(r#"
        package.path = root .. '/lua/?.lua;' .. root .. '/examples/nefor-agent/?.lua'
        local sent = {}
        local receive = require('nodes.actions').new(function(b) sent[#sent+1] = b end, 'actions')
        receive(fire)
        assert(sent[1].kind == 'action.request' and sent[1].id == held.id)
        receive {kind='graph.node.cancel', reason='retired', run_id=fire.run_id, node_id=fire.node_id}
        assert(sent[2].kind == 'action.cancel' and sent[2].id == held.id)
        receive(held)
        assert(#sent == 2)
    "#).exec().unwrap();
}

/// The planner and both copies of the worker use the real answer-file tool.
/// Each worker reports where it wrote so a shared folder cannot pass by luck.
#[test]
fn traversal_gives_each_worker_a_private_answer_file() {
    if deadline::supervise() {
        return;
    }
    let program = r#"
import agents.{AgentConfig, agent}
import nefor.{>>>, DynamicList, ToolApprovalPolicy, Toolset, compile_graph, result_map, source, traverse}
type Answer {ticket: String, path: String}
let tools = Toolset {policy: ToolApprovalPolicy.Default, tools: []}
let plan = agent<String, DynamicList<String>>("plan", AgentConfig {
  system: "Plan the tickets.", toolset: tools,
})
let worker = agent<String, Answer>("worker", AgentConfig {
  system: "Handle one ticket.", toolset: tools,
})
compile_graph(result_map(source("start", "Plan") >>> plan, traverse("tickets", worker)))
"#;
    let model = r#"
local mock = require("libs.mock-provider")
local program = [=[__PROGRAM__]=]
return { respond = function(request)
  local last = request.messages[#request.messages]
  if last.content == "go" then return mock.tool_call("mag-apply", {file="tickets.mag", content=program}) end
  if last.name == "write_file" then return mock.text("Written.") end
  local planning = request.system:find("Plan the tickets.", 1, true)
  if planning or request.system:find("Handle one ticket.", 1, true) then
    local path = assert(last.content:match("to this file, with `write_file`:%s+(%S+)"))
    local answer = planning and {items = {"first", "second"}} or {ticket = last.content:match("^%a+"), path = path}
    return mock.tool_call("write_file", {path = path, new_string = nefor.json.encode(answer)})
  end
  return mock.text(type(last.content) == "string" and last.content or nefor.json.encode(last.content))
end }
"#;
    let nefor = Nefor::new(&model.replace("__PROGRAM__", program));
    let seen = nefor.exec(&["--one-shot", "--json", "--permission-mode", "auto", "go"]);
    let (_, report) = completed(&seen.answer());
    let result = &report["value"];
    assert_eq!(result["constructor"], "Ok", "{report}");
    let answers = result["value"]["items"].as_array().unwrap();
    assert_eq!(answers.len(), 2);
    for (answer, ticket) in answers.iter().zip(["first", "second"]) {
        assert_eq!(answer["constructor"], "Ok", "{answer}");
        assert_eq!(answer["value"]["ticket"], ticket);
        assert!(answer["value"]["path"]
            .as_str()
            .unwrap()
            .ends_with("/answer.json"));
    }
    assert_ne!(answers[0]["value"]["path"], answers[1]["value"]["path"]);
}

#[test]
fn the_script_only_review_can_recover_or_return_the_failed_check() {
    if deadline::supervise() {
        return;
    }
    let run = |node: &str| {
        let program = format!(
            "import nefor.{{compile_graph}}\nimport review.checks.{{run, workflow}}\ncompile_graph({node})"
        );
        let (answer, _) = apply_program(&program, "auto");
        completed(&answer).1["value"].clone()
    };
    let approved = run("workflow");
    assert_eq!(approved["constructor"], "Right");
    assert_eq!(approved["value"]["stdout"], "approved\n");
    let spent = run("run(0)");
    assert_eq!(spent["constructor"], "Left");
    assert_eq!(spent["value"]["constructor"], "Retry");
    assert_eq!(spent["value"]["value"]["termination"]["value"]["code"], 1);
}
