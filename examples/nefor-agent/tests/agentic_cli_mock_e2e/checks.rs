//! The workflow of the book that works until its checks pass, with checks that a test can
//! make fail. The agent writes how often it has been asked, and the checks look at that.

use super::{deadline, nefor::Nefor, stock_mag::completed};
use serde_json::{json, Value};

const CHAPTER: &str = include_str!("../../../../mag/book/02. nefor/04. Development Workflows.md");
const CHECKS: &str = "cargo check && cargo clippy -- -D warnings && cargo test";

const MODEL: &str = r#"
local mock = require("libs.mock-provider")
local program = [=[
__PROGRAM__
]=]
-- Which of the agent's attempts the provider fails, if any.
local provider_down = __PROVIDER_DOWN__

local function asked_so_far(messages)
  local asked = {}
  for _, message in ipairs(messages) do
    if message.role == "user" then asked[#asked + 1] = message.content end
  end
  return asked
end

local function implement(request)
  local last = request.messages[#request.messages]
  if last.name == "write_file" then return mock.text("Done.") end
  local asked = asked_so_far(request.messages)
  local file = assert(io.open("asked.json", "w"))
  file:write(nefor.json.encode(asked))
  file:close()
  if #asked == provider_down then return mock.error("the provider is down") end
  return mock.tool_call("write_file", { path = "attempt-" .. #asked .. ".txt", new_string = "work" })
end

return { respond = function(request)
  if request.system:find("When its checks have failed", 1, true) then return implement(request) end
  local last = request.messages[#request.messages]
  if last.role == "user" and last.content == "go" then
    return mock.tool_call("mag-apply", { file = "work.mag", content = program })
  end
  return mock.text(type(last.content) == "string" and last.content or nefor.json.encode(last.content))
end }
"#;

/// Runs the workflow with these checks, and with a provider that is down at one of the
/// attempts. Returns its result, and everything that the workflow had asked in the
/// conversation of the agent by its last attempt.
fn work_until(
    chapter: &str,
    checks: &str,
    provider_down: Option<u32>,
) -> (Value, Vec<Value>, String) {
    let program = chapter
        .split("```")
        .find_map(|fence| fence.strip_prefix("mag\nimport agents.{}"))
        .expect("the chapter has the workflow");
    assert!(program.contains(CHECKS));
    let program = format!("import agents.{{}}{}", program.replace(CHECKS, checks));
    let provider_down = provider_down.map_or("nil".into(), |attempt| attempt.to_string());
    let model = MODEL.replace("__PROVIDER_DOWN__", &provider_down);
    let nefor = Nefor::new(&model.replace("__PROGRAM__", &program));
    let seen = nefor.exec(&["--one-shot", "--json", "--permission-mode", "yolo", "go"]);
    let answer = seen.answer();
    let (_, result) = completed(&answer);
    let asked: Vec<Value> = serde_json::from_str(&nefor.read("asked.json")).unwrap();
    let value_of = |task: &Value| {
        let task: Value = serde_json::from_str(task.as_str().unwrap()).unwrap();
        task["value"].clone()
    };
    let asked = asked.iter().map(value_of).collect();
    (result["value"].clone(), asked, answer)
}

#[test]
fn checks_that_fail_twice_send_the_agent_back_with_what_they_printed() {
    if deadline::supervise() {
        return;
    }
    let (result, asked, answer) = work_until(
        CHAPTER,
        "ls attempt-* | tail -1; test -e attempt-3.txt",
        None,
    );
    assert!(answer.contains("task ×3"), "{answer}");
    assert!(answer.contains("checks ×3"), "{answer}");
    assert!(answer.contains("Failed ×2, Passed ×1"), "{answer}");
    assert!(answer.contains("retries ×2"), "{answer}");
    assert_eq!(result["constructor"], "Right", "{result}");
    assert_eq!(result["value"]["constructor"], "Done", "{result}");
    assert_eq!(result["value"]["value"]["stdout"], "attempt-3.txt\n");
    let failed = |attempt: &str| {
        json!({"constructor": "ChecksFailed", "value": {"stdout": attempt, "stderr": "",
            "termination": {"constructor": "ProcessExited", "value": {"code": 1}}}})
    };
    let task = json!({"constructor": "Task", "value": "Add a --quiet option."});
    let expected = [task, failed("attempt-1.txt\n"), failed("attempt-2.txt\n")];
    assert_eq!(asked, expected);
}

#[test]
fn a_timed_out_check_can_be_retried_with_its_partial_output() {
    if deadline::supervise() {
        return;
    }
    let short = CHAPTER.replace("Timeout.Minutes(20)", "Timeout.Seconds(1)");
    let checks =
        "if ! test -e attempt-2.txt; then printf partial; printf warning >&2; sleep 30; fi";
    let (result, asked, answer) = work_until(&short, checks, None);
    assert_eq!(result["value"]["constructor"], "Done", "{result}");
    assert_eq!(asked.len(), 2);
    assert_eq!(
        asked[1],
        json!({"constructor":"ChecksFailed", "value":{"stdout":"partial", "stderr":"warning",
            "termination":{"constructor":"ProcessTimedOut", "value":{"milliseconds":1000}}}})
    );
    assert!(answer.contains("timeout 1000ms ×1"), "{answer}");
    assert!(answer.contains("Failed ×1, Passed ×1"), "{answer}");
    assert!(answer.contains("retries ×1"), "{answer}");
}

#[test]
fn checks_that_never_pass_end_the_workflow_after_the_last_retry() {
    if deadline::supervise() {
        return;
    }
    let (result, asked, _) = work_until(CHAPTER, "echo broken >&2; exit 1", None);
    assert_eq!(result["constructor"], "Left", "{result}");
    assert_eq!(result["value"]["constructor"], "ChecksFailed");
    assert_eq!(result["value"]["value"]["stderr"], "broken\n");
    assert_eq!(asked.len(), 4, "{asked:#?}");
}

#[test]
fn an_agent_that_fails_ends_the_workflow_with_its_error() {
    if deadline::supervise() {
        return;
    }
    let (result, asked, _) = work_until(CHAPTER, "echo broken >&2; exit 1", Some(2));
    assert_eq!(result["constructor"], "Right", "{result}");
    assert_eq!(result["value"]["constructor"], "AgentFailed", "{result}");
    let error = result["value"]["value"].to_string();
    assert!(error.contains("the provider is down"), "{error}");
    assert_eq!(asked.len(), 2, "{asked:#?}");
}

/// A real file edit, the reviewer's private answer file, and a check that rejects
/// the edit. The answer to Reflect cannot submit the work for another review.
#[test]
fn the_review_workflow_reports_a_failed_check_to_the_lead() {
    if deadline::supervise() {
        return;
    }
    let program = r#"
import nefor.{ShellScriptParams, Timeout}
import nefor.preview.{preview}
import review.steps.{Job}
import review.inferred.{run}
let job = Job {
  task: "Write quiet in mode.txt.",
  test: ShellScriptParams {script: "grep quiet mode.txt", cwd: ".", timeout: Timeout.Seconds(5)},
  retries: 0,
}
preview(run(job), [["work", "implement"], ["work", "test"], ["work", "retry"]])
"#;
    let model = r#"
local mock = require("libs.mock-provider")
local program = [=[__PROGRAM__]=]
return { respond = function(request)
  local last = request.messages[#request.messages]
  if request.system:find("Implement Task", 1, true) then
    if last.name == "write_file" then return mock.text("I wrote mode.txt.") end
    local work = nefor.json.decode(last.content).value
    if work.constructor == "Task" then
      return mock.tool_call("write_file", { path = "mode.txt", new_string = "loud" })
    end
    if work.constructor == "Reflect" and work.value.constructor == "ChecksFailed" then
      return mock.text("grep exited " .. work.value.value.termination.value.code .. ". Please review again.")
    end
    return mock.error("Unexpected request to the implementer")
  end
  if request.system:find("Review the patch.", 1, true) then
    if last.name == "write_file" then return mock.text("Approved.") end
    local path = last.content:match("to this file, with `write_file`:%s+(%S+)")
    return mock.tool_call("write_file", { path = path, new_string = '{"constructor":"Approved","value":null}' })
  end
  if last.content == "go" then return mock.tool_call("mag-write-file", { file = "review.mag", new_string = program }) end
  if last.name == "mag-write-file" then return mock.tool_call("mag-preview", { file = "review.mag" }) end
  if last.name == "mag-preview" then
    local preview = nefor.json.decode(last.content)
    if not preview.workflow_preview:find("retry → ↩ implement", 1, true)
      or not preview.workflow_tree:find("implementer", 1, true) then
      return mock.error("Expected both the loop and the full workflow")
    end
    return mock.tool_call("mag-apply", { file = "review.mag" })
  end
  return mock.text(type(last.content) == "string" and last.content or nefor.json.encode(last.content))
end }
"#;
    let nefor = Nefor::new(&model.replace("__PROGRAM__", program));
    let seen = nefor.exec(&["--one-shot", "--json", "--permission-mode", "auto", "go"]);
    let (_, report) = completed(&seen.answer());
    assert_eq!(
        report["value"],
        json!({"constructor":"Stuck","value":"grep exited 1. Please review again."})
    );
    assert_eq!(nefor.read("mode.txt"), "loud");
}
