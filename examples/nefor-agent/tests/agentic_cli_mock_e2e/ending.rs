//! What is left of a nefor that is stopped, killed, or loses one of its programs: nothing that
//! runs, and a session that says how it ended.

use super::{
    deadline,
    nefor::{all_end, kill, Nefor, Running, Seen, OBEYS, REMEMBERS},
};
use serde_json::{json, Value};
use std::{collections::BTreeSet, net::TcpListener, thread};

/// Starts a workflow that sleeps, and waits for it.
const SLEEPS: &str = r#"
local mock = require("libs.mock-provider")
return { respond = function(request)
  if request.messages[#request.messages].role ~= "user" then mock.sleep(600000) end
  return mock.tool_call("mag-apply", { file = "sleep.mag", content = [=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("sleep", ShellScriptParams {
  script: "echo $$ > sleeper; exec sleep 600", cwd: ".", timeout: Timeout.Seconds(600),
}))
]=] })
end }"#;

/// nefor at work, and the pid of the `sleep` that its workflow runs.
fn at_work(nefor: &Nefor) -> (Running, u32) {
    let running = nefor.start(&["--one-shot", "--json", "--permission-mode", "yolo", "sleep"]);
    let sleeper = nefor.wait_for_line("sleeper").parse().unwrap();
    (running, sleeper)
}

/// The lead and its workflow have ended, and nothing follows.
fn assert_all_was_ended(saved: &[Value]) {
    let runs = |kind: &str| -> BTreeSet<_> {
        let of_kind = saved.iter().filter(|message| message["kind"] == kind);
        of_kind
            .map(|message| message["run_id"].as_str().unwrap())
            .collect()
    };
    assert_eq!(runs("mag.run_started").len(), 2);
    assert_eq!(runs("mag.run_started"), runs("mag.run_result"));
    assert_eq!(saved.last().unwrap()["kind"], "sessions.session_end");
}

#[test]
fn an_interrupt_ends_the_work_and_the_next_nefor_does_not_take_it_up() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(SLEEPS);
    let (running, sleeper) = at_work(&nefor);
    running.signal(libc::SIGINT);
    let seen = running.ends();
    assert_eq!(seen.code(), Some(130), "{seen:?}");
    assert_eq!(seen.turn()["status"], "interrupted");
    all_end([sleeper]);
    let saved = nefor.saved(&seen.session());
    assert_all_was_ended(&saved);
    let mut turns = saved.iter();
    let turn = turns.find(|message| message["kind"] == "conversation.turn_ended");
    assert_eq!(turn.unwrap()["how"], "Cancelled");

    nefor.model(REMEMBERS);
    let next = nefor.resume(&seen.session(), "never mind");
    assert_eq!(next.answer(), "sleep / never mind");
    let mut slept = nefor.saved(&seen.session());
    slept.retain(|message| message["operation"] == "shell.script");
    assert_eq!(slept.len(), 1, "{slept:?}");
}

/// Then nobody tells the engine to stop. It sees that its channel is closed.
#[test]
fn a_killed_nefor_leaves_nothing_running() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(SLEEPS);
    let (running, sleeper) = at_work(&nefor);
    let programs: Vec<_> = running.programs().into_iter().map(|(pid, _)| pid).collect();
    assert!(programs.contains(&sleeper));
    running.signal(libc::SIGKILL);
    running.ends();
    all_end(programs);
    assert_all_was_ended(&nefor.saved(&nefor.only_session()));
}

/// Then nothing is left to write down what became of the workflow, so nobody knows. The lead
/// hears that with the next prompt.
#[test]
fn after_a_crash_the_session_goes_on() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(SLEEPS);
    let (running, sleeper) = at_work(&nefor);
    kill(running.program("nefor-lua-executor"), libc::SIGKILL);
    let seen = running.ends();
    assert_eq!(seen.code(), Some(1), "{seen:?}");
    all_end([sleeper]);

    nefor.model(REMEMBERS);
    let next = nefor.resume(&nefor.only_session(), "never mind").answer();
    let heard = "sleep / The workflow sleep was stopped halfway, so its work may be \
                 not done/partially done/fully done. Check before you run it again. / never mind";
    assert_eq!(next, heard);
}

#[test]
fn a_lost_program_fails_the_turn_and_says_which_one() {
    if deadline::supervise() {
        return;
    }
    thread::scope(|scope| {
        for (program, told) in [
            ("mag-plugin", "mag stopped with exit code 143"),
            ("tool-gate", "tool-gate stopped with exit code 143"),
            ("basic-tools", "basic-tools stopped with exit code 0"),
        ] {
            scope.spawn(move || {
                let nefor = Nefor::new(SLEEPS);
                let (running, sleeper) = at_work(&nefor);
                kill(running.program(program), libc::SIGTERM);
                let seen = running.ends();
                all_end([sleeper]);
                assert_lost(&nefor, &seen, told);
            });
        }
        scope.spawn(|| {
            // A service that takes a request and never answers.
            let service = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut nefor = Nefor::new(REMEMBERS);
            std::fs::write(
                nefor.config("config/local.lua"),
                format!(
                    r#"return {{ provider = "lab", model = "small", extra_providers = {{
                      {{ kind = "openai", name = "lab", base_url = "http://{}" }} }} }}"#,
                    service.local_addr().unwrap()
                ),
            )
            .unwrap();
            let running = nefor.start(&["--one-shot", "--json", "hello"]);
            deadline::waiting_for("a request to the service");
            let _request = service.accept().unwrap();
            kill(running.program("openai-provider"), libc::SIGTERM);
            assert_lost(&nefor, &running.ends(), "lab stopped with exit code 143");
        });
    });
}

/// Nobody knows what became of the call, and that is what is saved.
#[test]
fn a_tool_whose_program_dies_at_work_has_no_answer() {
    if deadline::supervise() {
        return;
    }
    let mut nefor = Nefor::new(OBEYS);
    nefor.lead_may("write_file");
    nefor.hook(
        r#"return function(phase, value)
          for _, actor in ipairs(phase == "actor-start" and value or {}) do
            if actor.name == "basic-tools" then
              actor.watch_write = function(line, program)
                if line:find("notes.txt", 1, true) then return program:kill() end
                return program:write(line)
              end
            end
          end
          return value
        end"#,
    );
    let write = json!([
        {"name": "write_file", "arguments": {"path": "notes.txt", "new_string": "text"}},
    ]);
    let seen = nefor.ask(&write.to_string());
    assert_lost(&nefor, &seen, "basic-tools stopped with exit code 137");
    let mut results = nefor.saved(&seen.session());
    results.retain(|message| message["kind"] == "tool.result");
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["unanswered"], true, "{results:?}");
}

/// Whoever waits for the part with the mistake would wait forever, so nobody waits.
#[test]
fn a_mistake_in_the_lua_code_ends_it() {
    if deadline::supervise() {
        return;
    }
    let actor = |name: &str, kind: &str| {
        let hook = format!(
            r#"for _, actor in ipairs(phase == "actor-start" and value or {{}}) do
              local receive = actor.receive_msg
              actor.receive_msg = function(entry)
                if actor.name == "{name}" and entry.payload:find('"kind":"{kind}"', 1, true) then
                  error("a mistake in {name}", 0)
                end
                return receive(entry)
              end
            end"#
        );
        (name.to_owned(), hook)
    };
    let module = |name: &str, function: &str| {
        let hook = format!(
            r#"if phase == "composition-start" then
              require("{name}").{function} = function() error("a mistake in {name}", 0) end
            end"#
        );
        (name.to_owned(), hook)
    };
    let fails = |(place, hook): (String, String)| {
        let nefor = Nefor::new(OBEYS);
        nefor.write("notes.txt", "text");
        nefor.hook(&format!(
            "return function(phase, value) {hook} return value end"
        ));
        let read = json!([{"name": "read_file", "arguments": {"path": "notes.txt"}}]);
        let seen = nefor.exec(&["--one-shot", &read.to_string()]);
        assert_eq!((seen.code(), &*seen.stdout), (Some(1), ""), "{seen:?}");
        let told = format!("nefor: Lua error: runtime error: a mistake in {place}\n");
        assert!(seen.stderr.contains(&told), "{seen:?}");
        nefor
    };
    thread::scope(|scope| {
        for mistake in [
            module("frontend.chat.entry", "finished"),
            module("nodes.chosen_model", "first"),
            actor("mag-llm", "conversation.provider.event"),
            actor("mock-plugin", "conversation.provider.invoke"),
            actor("basic-tools", "basic-tools.file.execute"),
        ] {
            scope.spawn(move || {
                let nefor = fails(mistake);
                let saved = nefor.saved(&nefor.only_session());
                assert_eq!(saved.last().unwrap()["kind"], "sessions.session_end");
            });
        }
        // It ends before it takes the prompt, and then there is nothing to save.
        scope.spawn(|| {
            let nefor = fails(actor("lead", "sessions.session_start"));
            assert!(!nefor.path("data/nefor/sessions").exists());
        });
    });
}

fn assert_lost(nefor: &Nefor, seen: &Seen, told: &str) {
    assert_eq!(seen.code(), Some(1), "{seen:?}");
    let turn = seen.turn();
    assert_eq!(turn["status"], "error", "{seen:?}");
    let message = turn["error"]["message"].as_str().unwrap();
    assert!(message.starts_with(told), "{seen:?}");
    let saved = nefor.saved(&seen.session());
    assert_eq!(saved.last().unwrap()["kind"], "sessions.session_end");
}
