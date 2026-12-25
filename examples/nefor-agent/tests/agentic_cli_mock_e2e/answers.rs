//! What `nefor exec` prints, and the code it exits with.

use super::{
    deadline,
    nefor::{Nefor, REMEMBERS},
};
use serde_json::json;

#[test]
fn a_script_gets_the_answer_and_nothing_else() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(REMEMBERS);
    let seen = nefor.exec(&["--one-shot", "hello"]);
    assert_eq!(seen.code(), Some(0), "{seen:?}");
    assert_eq!((&*seen.stdout, &*seen.stderr), ("hello\n", ""));

    nefor.model(
        r#"local mock = require("libs.mock-provider")
        return { respond = function() return mock.error("the model is on holiday") end }"#,
    );
    let seen = nefor.exec(&["--one-shot", "hello"]);
    assert_eq!((seen.code(), &*seen.stdout), (Some(1), ""), "{seen:?}");
    assert!(seen.stderr.starts_with("nefor: "), "{seen:?}");
    assert!(seen.stderr.contains("the model is on holiday"), "{seen:?}");
}

/// It isn't told where the answer is.
#[test]
fn what_goes_wrong_beside_a_turn_is_told_on_stderr() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(REMEMBERS);
    nefor.hook(
        r#"return function(phase, value)
          if phase ~= "composition-start" then return value end
          nefor.bus.on_event("tool-gate.hello", function()
            require("core.envelope").emit_as("extra", nil, { kind = "tool-gate.tools.advertise", source = "extra",
              tools = { { name = "broken", description = "no display", input_schema = {} } } })
          end)
          return value
        end"#,
    );
    let told = "Tool advertisement rejected: extra: Invalid display for broken";
    let seen = nefor.exec(&["--one-shot", "hello"]);
    assert_eq!((seen.code(), &*seen.stdout), (Some(0), "hello\n"));
    let mut lines: Vec<_> = seen.stderr.lines().collect();
    lines.retain(|line| line.starts_with("nefor: "));
    assert_eq!(lines.len(), 1, "{seen:?}");
    assert!(lines[0]["nefor: ".len()..].starts_with(told), "{seen:?}");

    let seen = nefor.ask("hello");
    let turn = seen.turn();
    assert_eq!(
        (&turn["status"], &turn["answer"]),
        (&json!("success"), &json!("hello"))
    );
    let mut events = seen.events();
    events.retain(|event| event["type"] == "error");
    assert_eq!(events.len(), 1, "{events:?}");
    let part = |name: &str| events[0][name].as_str().unwrap().to_owned();
    let text = part("title") + ": " + &part("message");
    assert!(text.starts_with(told), "{text}");
}

#[test]
fn a_misspelt_tool_stops_the_start_and_no_tools_at_all_do_not() {
    if deadline::supervise() {
        return;
    }
    let mut nefor = Nefor::new(REMEMBERS);
    nefor.toolsets(|sets| sets["lead"]["tools"][0] = "raed_file".into());
    let seen = nefor.exec(&["--one-shot", "hello"]);
    assert_eq!((seen.code(), &*seen.stdout), (Some(2), ""), "{seen:?}");
    let told = "names unregistered tool `raed_file`";
    assert!(seen.stderr.contains(told), "{seen:?}");
    assert!(!nefor.path("data/nefor/sessions").exists());

    nefor.toolsets(|sets| {
        for set in ["lead", "read_only", "general"] {
            sets[set]["tools"] = json!([]);
        }
    });
    assert_eq!(nefor.ask("hello").answer(), "hello");
}

#[test]
fn it_says_which_program_does_not_start_and_can_be_stopped() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(
        r#"return { starts_in_ms = false, respond = function() error("it was asked") end }"#,
    );
    let running = nefor.start(&["--one-shot", "hello"]);
    running.complains("waiting for");
    running.signal(libc::SIGINT);
    let seen = running.ends();
    assert_eq!((seen.code(), &*seen.stdout), (Some(130), ""));
    assert_eq!(seen.stderr, "nefor: waiting for mock-plugin to start\n");
}
