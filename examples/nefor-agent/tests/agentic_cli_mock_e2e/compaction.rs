//! Agents of workflows whose conversations get full. The window of the model is 100 tokens here,
//! so a number of tokens is a percentage.

use super::agents::{last, roles, run, with_agent, with_workflow, Run};
use super::{deadline, nefor::Nefor};
use serde_json::{json, Value};
use std::fs;

/// Turns compaction on.
fn compacting(mut nefor: Nefor) -> Nefor {
    let policy = "{ soft_percent = 60, step_percent = 10, hard_percent = 90 }";
    fs::write(
        nefor.config("config/local.lua"),
        format!("return {{ compaction_policy = {policy} }}"),
    )
    .unwrap();
    nefor
}

/// An agent whose model is `model`, and whose conversation becomes `checkpoint`.
fn agent(model: &str, checkpoint: &str) -> Nefor {
    let model = format!("{model}\nend\nlocal function COMPACT(messages, mock)\n  {checkpoint}");
    let nefor = compacting(with_agent("TextAnswer", &model));
    nefor.write("notes.txt", "a note");
    nefor
}

fn compactions(nefor: &Nefor) -> Vec<Value> {
    let lines = nefor.read("compactions.jsonl");
    let lines = lines.lines().map(serde_json::from_str);
    lines.map(Result::unwrap).collect()
}

/// What the provider said about compactions.
fn said(run: &Run) -> Vec<&str> {
    let asked: Vec<_> = run
        .of_kind("conversation.provider.compact")
        .iter()
        .map(|body| body["request_id"].clone())
        .collect();
    run.of_kind("conversation.provider.event")
        .into_iter()
        .filter(|body| asked.contains(&body["request_id"]))
        .map(|body| body["event"].as_str().unwrap())
        .collect()
}

#[test]
fn a_model_that_is_told_so_compacts_its_conversation_beside_another_call() {
    if deadline::supervise() {
        return;
    }
    let nefor = agent(
        r#"(messages, mock)
  local last = messages[#messages]
  if last.role == "user" then return mock.tool_call("read_file", { path = "notes.txt" }, { tokens = 65 }) end
  if last.role == "system" then
    return mock.tool_calls({
      { id = "a", name = "self_compact" }, { id = "b", name = "read_file", arguments = { path = "notes.txt" } },
    }, { tokens = 70 })
  end
  return mock.text("Done.", { tokens = 20 })"#,
        r#"return mock.checkpoint("the notes were read")"#,
    );
    let run = run(&nefor);
    assert_eq!(
        *run.result(),
        json!({"constructor": "Ok", "value": "Done."})
    );
    assert_eq!(said(&run), ["compacted"]);
    // The answer with the calls isn't a part of what becomes the checkpoint.
    let covered = ["system", "user", "assistant", "tool", "system"];
    assert_eq!(roles(&compactions(&nefor)[0]), covered);
    assert_eq!(run.requests.len(), 3);
    assert_eq!(roles(&run.requests[1]), covered);
    assert!(
        last(&run.requests[1]).starts_with("Context usage is 65% of the regular 100-token window")
    );
    let after = &run.requests[2];
    assert_eq!(
        roles(after),
        ["checkpoint", "system", "assistant", "tool", "tool"]
    );
    assert_eq!(after[0]["content"], "the notes were read");
    assert!(after[1]["content"]
        .as_str()
        .unwrap()
        .contains("AGENT UNDER TEST"));
    let result = after[3]["content"].as_str().unwrap();
    assert!(
        result.starts_with("The conversation was compacted"),
        "{result}"
    );
    assert_eq!(after[4]["content"], "a note");
}

#[test]
fn a_full_conversation_is_compacted_before_the_next_request() {
    if deadline::supervise() {
        return;
    }
    let nefor = agent(
        r#"(messages, mock)
  if messages[1].role == "checkpoint" then return mock.text("I know " .. messages[1].content) end
  return mock.tool_call("read_file", { path = "notes.txt" }, { tokens = 95 })"#,
        r#"return mock.checkpoint("the task")"#,
    );
    let run = run(&nefor);
    assert_eq!(
        *run.result(),
        json!({"constructor": "Ok", "value": "I know the task"})
    );
    assert_eq!(said(&run), ["compacted"]);
    assert_eq!(run.requests.len(), 2);
    let after = ["checkpoint", "system", "assistant", "tool"];
    assert_eq!(roles(&run.requests[1]), after);
}

#[test]
fn an_agent_ends_when_its_full_conversation_cannot_be_compacted() {
    if deadline::supervise() {
        return;
    }
    let nefor = agent(
        r#"(_, mock) return mock.tool_call("read_file", { path = "notes.txt" }, { tokens = 95 })"#,
        r#"return mock.error("the service is away")"#,
    );
    let run = run(&nefor);
    assert_eq!(run.requests.len(), 1);
    assert_eq!(said(&run), ["failed"]);
    let error = &run.result()["value"];
    assert_eq!(error["constructor"], "Failed", "{error}");
    let message = error["value"]["message"].as_str().unwrap();
    assert!(message.contains("the service is away"), "{message}");
}

/// The first compaction is stopped, together with the turn. The next prompt begins another.
#[test]
fn a_turn_can_be_stopped_while_its_conversation_is_compacted() {
    if deadline::supervise() {
        return;
    }
    let nefor = compacting(with_workflow(
        "",
        r#"(messages, mock)
  local tokens = messages[1].role == "checkpoint" and 20 or 95
  return mock.text("I heard " .. messages[#messages].content, { tokens = tokens })
end
local count = 0
local function COMPACT(messages, mock)
  count = count + 1
  if count == 1 then mock.sleep(600000) end
  return mock.checkpoint("one")"#,
    ));
    let chat = include_str!("agents_chat.mag").replace(
        "compaction: Compaction.Never",
        "compaction: Compaction.BeforeFull",
    );
    nefor.write("chat.mag", &chat);
    nefor.write("wait-for-turns.txt", "3");
    nefor.hook(include_str!("agents_host.lua"));
    let run = run(&nefor);
    let turns = nefor.read("outcomes.jsonl");
    let turns = turns.lines().map(|line| {
        let turn: Value = serde_json::from_str(line).unwrap();
        turn["constructor"].as_str().unwrap().to_owned()
    });
    let turns: Vec<_> = turns.take(3).collect();
    assert_eq!(turns, ["Answered", "Cancelled", "Answered"]);
    assert_eq!(said(&run), ["compacted"]);
    assert_eq!(compactions(&nefor).len(), 2);
    assert_eq!(roles(&run.requests[0]), ["system", "user"]);
    // The prompt of the stopped turn isn't lost: it is in what the second one covers.
    let covered = &compactions(&nefor)[1];
    let roles_of_covered = ["system", "user", "assistant", "user", "assistant"];
    assert_eq!(roles(covered), roles_of_covered);
    assert_eq!(covered[3]["content"], "two");
    assert_eq!(roles(&run.requests[1]), ["checkpoint", "system", "user"]);
    assert_eq!(last(&run.requests[1]), "three");
}

/// Nothing is asked and there is no such node or tool.
#[test]
fn an_agent_does_not_compact_unless_the_settings_say_so() {
    if deadline::supervise() {
        return;
    }
    let nefor = with_agent(
        "TextAnswer",
        r#"(messages, mock)
  if messages[#messages].role == "tool" then return mock.text("Done.") end
  return mock.tool_call("self_compact", {}, { tokens = 1000000 })"#,
    );
    let run = run(&nefor);
    let result = last(&run.requests[1]);
    assert!(result.contains("unknown tool `self_compact`"), "{result}");
    for body in run.of_kind("conversation.compaction.prepare.request") {
        assert!(body["conversation_id"].is_null(), "{body}");
    }
    let nodes = run.of_kind("mag.actor_spawned");
    let names = nodes.iter().map(|body| body["id"].as_str().unwrap());
    let names: Vec<_> = names.filter(|id| id.starts_with("reader.")).collect();
    assert!(names.contains(&"reader.llm") && !names.contains(&"reader.compact"));
}
