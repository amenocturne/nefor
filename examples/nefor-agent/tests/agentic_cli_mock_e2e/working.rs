//! Tools that really run: the programs, the files and the Git repositories are real.

use super::{
    deadline,
    nefor::{Nefor, OBEYS},
};
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs, os::unix::fs::symlink, process::Command};

/// The results of these tool calls, made one after the other.
fn results(nefor: &Nefor, mode: &str, calls: Value) -> Vec<String> {
    let calls = calls.to_string();
    let seen = nefor.exec(&["--one-shot", "--json", "--permission-mode", mode, &calls]);
    serde_json::from_str(&seen.answer()).unwrap()
}

fn write(path: &str) -> Value {
    json!({"name": "write_file", "arguments": {"path": path, "new_string": "text"}})
}

/// Files are written in the folder of the start and in those of the settings. It counts where a
/// path really leads.
#[test]
fn files_are_written_only_where_they_may_be() {
    if deadline::supervise() {
        return;
    }
    let mut nefor = Nefor::new(OBEYS);
    nefor.lead_may("write_file");
    let settings = nefor.config("config/local.lua");
    fs::write(settings, "return { write_folders = { '~/shared' } }").unwrap();
    let outside = tempfile::tempdir().unwrap();
    for folder in ["shared", "shared-not"] {
        let real = outside.path().join(folder);
        fs::create_dir(&real).unwrap();
        symlink(real, nefor.path("home").join(folder)).unwrap();
    }

    let calls = json!([
        write("here.txt"),
        write("home/shared/there.txt"),
        write("home/shared-not/no.txt")
    ]);
    let written = |file: &str| outside.path().join(file).exists();
    assert_eq!(
        results(&nefor, "auto", calls.clone()),
        [
            "wrote 4 bytes to here.txt",
            "wrote 4 bytes to home/shared/there.txt",
            "[tool error] tool `write_file` was not run: \
             the resolved destination is outside the configured write folders",
        ]
    );
    assert_eq!(nefor.read("here.txt"), "text");
    assert!(written("shared/there.txt") && !written("shared-not/no.txt"));

    // Whoever starts it with yolo has said that anything goes.
    results(&nefor, "yolo", calls);
    assert!(written("shared-not/no.txt"));
}

/// The book's workflow with a Git worktree: an agent works in the worktree and a script checks
/// it, or Git's reason is the result.
#[test]
fn a_workflow_works_in_the_worktree_it_makes_or_says_why_there_is_none() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(&format!(
        r#"local obeys = (function() {OBEYS} end)()
        local mock = require("libs.mock-provider")
        return {{ respond = function(request)
          if not request.system:find("Do the task in the Git worktree", 1, true) then return obeys.respond(request) end
          if request.messages[#request.messages].role == "tool" then return mock.text("It is done.") end
          return mock.tool_call("write_file", {{ path = ".worktrees/quiet-option/work.txt", new_string = "the work" }})
        end }}"#
    ));
    let git = |args: &[&str]| {
        let done = Command::new("git")
            .current_dir(nefor.folder())
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
            .args(args)
            .status()
            .unwrap();
        assert!(done.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);

    let book = include_str!("../../../../mag/book/workflows/04. Development Workflows.md");
    let (_, section) = book.split_once("## A worktree for the agent\n").unwrap();
    let (_, program) = section.split_once("```mag\n").unwrap();
    let (program, _) = program.split_once("```").unwrap();
    let checks = r"git branch --show-current; cat work.txt; head -c 1000000 /dev/zero | tr '\\000' x; echo the end";
    assert!(program.contains("cargo test"));
    let program = program.replace("cargo test", checks);
    let apply =
        |file: &str| json!({"name": "mag-apply", "arguments": {"file": file, "content": program}});

    let results = results(&nefor, "yolo", json!([apply("one.mag"), apply("two.mag")]));
    let [made, not_made] = &results[..] else {
        panic!("{results:?}")
    };
    assert!(
        made.contains(r#""stdout":"quiet-option\nthe workxxxx"#),
        "{made}"
    );
    // The model gets a part, and is told where the rest is.
    assert!(made.len() < 100_000, "{}", made.len());
    let whole = made
        .split_once("Output written to ")
        .and_then(|(_, rest)| rest.split_once(';'))
        .map(|(path, _)| fs::read_to_string(path).unwrap())
        .unwrap();
    assert!(whole.contains(&("x".repeat(1_000_000) + r"the end\n")));

    assert!(not_made.contains("NotMade"), "{not_made}");
    let why = "fatal: a branch named 'quiet-option' already exists";
    assert!(not_made.contains(why), "{not_made}");
}

/// The model is told what was wrong with its call, and goes on.
#[test]
fn a_call_that_cannot_be_made_does_not_end_the_turn() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(
        r#"local mock = require("libs.mock-provider")
        local told = {}
        return { respond = function(request)
          local last = request.messages[#request.messages]
          if last.role ~= "user" then told[#told + 1] = last.content end
          if #told == 0 then return mock.tool_call("read_file", '{"path": "notes') end
          if #told == 1 then return mock.tool_call("read_file", '["notes.txt"]') end
          if #told == 2 then return mock.tool_call("bash", { command = "touch it-ran" }) end
          return mock.text(table.concat(told, "\n"))
        end }"#,
    );
    let answer = nefor
        .exec(&["--one-shot", "--json", "--permission-mode", "yolo", "hello"])
        .answer();
    let told: Vec<_> = answer.lines().collect();
    assert_eq!(told.len(), 3, "{told:?}");
    for told in &told[..2] {
        assert_eq!(
            *told,
            "[tool error] The arguments aren't a JSON object, so the call was not made. \
             Pass {} for a tool without arguments."
        );
    }
    assert!(
        told[2].starts_with("[tool error] unknown tool `bash`; available tools: read_file, "),
        "{told:?}"
    );
    assert!(!nefor.path("it-ran").exists());
}

#[test]
fn all_agents_have_the_model_that_the_person_chose() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(
        r#"local mock = require("libs.mock-provider")
        local program = [=[
import agents.{}
import nefor.{>>>, TextAnswer, compile_graph, read_only_tools, source}
compile_graph(source("task", "work") >>> agents.agent<String, TextAnswer>("worker", agents.AgentConfig {
  system: "You are the worker.", toolset: read_only_tools,
}))
]=]
        return { respond = function(request)
          if request.system:find("You are the worker.", 1, true) then return mock.text("worked") end
          if request.messages[#request.messages].content ~= "hello" then return mock.text("done") end
          return mock.tool_call("mag-apply", { file = "worker.mag", content = program })
        end }"#,
    );
    let model = ["--model", "mock-plugin/another", "--effort", "medium"];
    let seen = nefor.exec(&[&model[..], &["--one-shot", "--json", "hello"]].concat());
    assert_eq!(seen.answer(), "done");
    let mut requests = nefor.saved(&seen.session());
    requests.retain(|message| message["kind"] == "conversation.provider.invoke");
    let talks: BTreeSet<_> = requests
        .iter()
        .map(|request| request["conversation_id"].as_str())
        .collect();
    assert_eq!(talks.len(), 2, "{requests:?}");
    for request in &requests {
        assert_eq!(request["model"], "another", "{request}");
        assert_eq!(request["reasoning_effort"], "medium", "{request}");
    }
}

#[test]
fn the_lead_and_a_worker_can_inspect_mag_in_their_own_workspaces() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(OBEYS);
    let replies = results(
        &nefor,
        "auto",
        json!([
            {"name":"mag-inspect","arguments":{"query":"doc","target":"nefor.Node"}},
            {"name":"mag-write-file","arguments":{"file":"probe.mag","new_string":"let x = 7\n(x, ())"}},
            {"name":"mag-inspect","arguments":{"query":"eval","target":"probe.mag"}}
        ]),
    );
    assert!(replies[0].contains("workflow_program"), "{replies:?}");
    let answer: Value = serde_json::from_str(&replies[2]).unwrap();
    assert_eq!(answer["value"], json!([7, null]));
    assert_eq!(answer["bindings"], json!([{"name":"x","type":"Int"}]));

    let worker = super::agents::with_agent(
        "TextAnswer",
        r#"(messages, mock)
  local last = messages[#messages]
  if last.name == "mag-write-file" then
    return mock.tool_call("mag-inspect", { query = "type", target = "worker.mag" })
  end
  if last.name == "mag-inspect" then return mock.text(last.content) end
  return mock.tool_call("mag-write-file", { file = "worker.mag", new_string = [=[
import nefor.{read_only_tools}
import agents.{AgentConfig}
let reviewer = AgentConfig {system: "Review.", toolset: read_only_tools}
reviewer
]=] })"#,
    );
    let run = super::agents::run(&worker);
    let response: Value = serde_json::from_str(run.result()["value"].as_str().unwrap()).unwrap();
    assert_eq!(response["bindings"][0]["name"], "reviewer");
    assert!(response["type"].as_str().unwrap().ends_with("AgentConfig"));
    assert!(response.get("value").is_none());
}
