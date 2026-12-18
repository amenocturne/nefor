use super::{deadline, isolated_example, run, successful_turn};
use serde_json::{json, Value};
use std::fs;

#[path = "model_prompt.rs"]
mod model_prompt;

fn apply(argv: Value) -> (String, Vec<Value>) {
    let program = r#"import nefor.{>>>, ProcessExecParams, ProcessResult, RetryGateConfig, Timeout, compile_graph, exec, retry_gate}
let command = exec("probe", ProcessExecParams {
  argv: __ARGV__, cwd: ".", timeout: Timeout.Seconds(5),
})
compile_graph(command >>> retry_gate<ProcessResult>("again", RetryGateConfig {max_retries: 1}))
"#;
    apply_program(&program.replace("__ARGV__", &argv.to_string()))
}

fn apply_program(program: &str) -> (String, Vec<Value>) {
    let dir = isolated_example("stock-mag-");
    fs::write(dir.join("sample.txt"), "haystack\n").unwrap();
    fs::write(
        dir.join("fixture-config/mock-provider/acceptance.lua"),
        r#"
local mock = require("libs.mock-provider")
local program = [=[
__PROGRAM__
]=]
mock.serve { respond = function(request)
  local last = request.messages[#request.messages]
  if last.role == "user" and last.content == "probe" then
    return mock.tool_call("mag-apply", {file="probe.mag", content=program})
  end
  local text = type(last.content) == "string" and last.content or nefor.json.encode(last.content)
  if last.name == "mag-apply" then
    -- A run that outlasts the tool's synchronous window answers with an
    -- acknowledgment and delivers its result later; wait for it so a slow
    -- machine takes the same path as a fast one.
    local ok, receipt = pcall(nefor.json.decode, text)
    if ok and type(receipt) == "table" and receipt.status == "executing" then
      return mock.tool_call("mag-await", {run_id=receipt.run_id})
    end
  end
  if last.name == "mag-apply" or last.name == "mag-await" then return mock.text(text) end
  return mock.error("Unexpected request after mag-apply")
end }
"#
        .replace("__PROGRAM__", program),
    )
    .unwrap();
    // The lead waits for a run that outlasts the tool's synchronous window.
    let manifest = dir.join("fixture-config/mag/lib/nefor/toolsets.json");
    let mut toolsets: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    toolsets["lead"]["tools"]
        .as_array_mut()
        .unwrap()
        .push(json!("mag-await"));
    fs::write(manifest, serde_json::to_vec(&toolsets).unwrap()).unwrap();
    let output = run(
        &dir,
        &[
            "exec",
            "--one-shot",
            "--json",
            "--permission-mode",
            "auto",
            "probe",
        ],
    );
    let response: Value = successful_turn(&output);
    assert_eq!(response["status"], "success", "{response}");
    assert!(!dir.join("refused.txt").exists());
    let trace = fs::read_to_string(dir.join("boundary-trace.jsonl")).unwrap();
    let events = trace
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    fs::remove_dir_all(dir).unwrap();
    (response["answer"].as_str().unwrap().to_owned(), events)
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
fn gate_approves_before_process_dispatch_and_retry_receives_the_nonzero_exit() {
    if deadline::supervise() {
        return;
    }
    let argv = json!(["grep", "needle", "sample.txt"]);
    let (answer, events) = apply(argv.clone());
    let receipt: Value = serde_json::from_str(&answer).unwrap_or_else(|_| panic!("{answer}"));
    assert_eq!(receipt["status"], "completed", "{receipt}");
    let run_id = receipt["run_id"].as_str().unwrap();
    let body = |i: usize| &events[i]["body"];
    let assessed = assessment(&events, "safe");
    let approved = one(&events, "lead-workflow.tool.invoke", |b| {
        b["name"] == "mag-apply"
    });
    assert_eq!(events[approved]["from"], "tool-gate");
    assert_eq!(body(approved)["id"], body(assessed)["id"]);
    let execute = one(&events, "mag.execute", |b| b["invocation_kind"] == "apply");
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
    let retry = one(&events, "graph.node.retry_gate", |_| true);
    let retried = done(retry);
    assert!(request < exit && exit < finished && finished < retry && retry < retried);
    let result = json!({
        "stdout":"", "stderr":"",
        "termination":{"constructor":"ProcessExited", "value":{"code":1}}
    });
    assert_eq!(body(finished)["output"]["value"], result);
    assert_eq!(body(retry)["input"], result);
    let decision = json!({"constructor":"Continue", "value":result});
    assert_eq!(body(retried)["output"]["value"], decision);
    assert_eq!(receipt["result"]["value"], decision);
}

#[test]
fn refused_process_never_starts_the_graph_or_dispatches_an_action() {
    if deadline::supervise() {
        return;
    }
    let (answer, events) = apply(json!(["touch", "refused.txt"]));
    assert!(
        answer.contains("auto mode refuses uncertain calls"),
        "{answer}"
    );
    assessment(&events, "unsure");
    for event in events {
        let body = &event["body"];
        match body["kind"].as_str() {
            Some("lead-workflow.tool.invoke") => assert_ne!(body["name"], "mag-apply"),
            Some("mag.execute") => assert_ne!(body["invocation_kind"], "apply"),
            Some("graph.node.process_exec" | "graph.node.retry_gate") => panic!("{event}"),
            Some("action.request") => assert_eq!(body["operation"], "git_worktree_root"),
            _ => {}
        }
    }
}

// Actions removes its waiter on cancellation. Replay the actual firing and
// result at the actor instead of racing native exit against cancellation.
fn replay_after_retirement(fire: &Value, result: &Value) {
    use mlua::LuaSerdeExt;
    let lua = mlua::Lua::new();
    let globals = lua.globals();
    globals
        .set("root", super::root().display().to_string())
        .unwrap();
    globals.set("fire", lua.to_value(fire).unwrap()).unwrap();
    globals.set("held", lua.to_value(result).unwrap()).unwrap();
    lua.load(r#"
        package.path = root .. '/lua/?.lua;' .. root .. '/examples/nefor-agent/?.lua'
        local sent = {}
        local receive = require('runtime.mag-actions').new(function(b) sent[#sent+1] = b end, 'actions')
        receive(fire)
        assert(sent[1].kind == 'action.request' and sent[1].id == held.id)
        receive {kind='graph.node.cancel', reason='retired', run_id=fire.run_id, node_id=fire.node_id}
        assert(sent[2].kind == 'action.cancel' and sent[2].id == held.id)
        receive(held)
        assert(#sent == 2)
    "#).exec().unwrap();
}

#[test]
fn retry_preserves_explicit_null_for_unit_through_typed_completion() {
    if deadline::supervise() {
        return;
    }
    let (answer, events) = apply_program(
        r#"import nefor.{RetryGateConfig, compile_graph, retry_gate}
compile_graph(retry_gate<Unit>("again", RetryGateConfig {max_retries: 1}))"#,
    );
    let receipt: Value = serde_json::from_str(&answer).unwrap_or_else(|_| panic!("{answer}"));
    assert_eq!(receipt["status"], "completed", "{receipt}");
    let retry = one(&events, "graph.node.retry_gate", |_| true);
    let fire = &events[retry]["body"];
    assert_eq!(fire.get("input"), Some(&Value::Null));
    assert_eq!(fire["run_id"], receipt["run_id"]);
    let done = one(&events, "graph.node.done", |b| {
        b["run_id"] == fire["run_id"]
            && b["node_id"] == fire["node_id"]
            && b["firing_id"] == fire["firing_id"]
    });
    assert!(retry < done);
    let decision = json!({"constructor":"Continue", "value":null});
    assert_eq!(events[done]["body"]["output"]["value"], decision);
    assert_eq!(receipt["result"]["value"], decision);
}
