//! `nefor exec` without `--one-shot`: it takes prompts until it is told to stop.

use super::{
    deadline,
    nefor::{hear, Nefor, REMEMBERS},
};
use serde_json::json;
use std::{env, fs, io::BufReader, io::Write, os::unix::net::UnixStream};

#[test]
fn bad_input_and_a_failed_turn_do_not_end_it() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(
        r#"local mock = require("libs.mock-provider")
        local tired = true
        return { respond = function()
          if not tired then return mock.text("better now") end
          tired = false
          return mock.error("not now")
        end }"#,
    );
    nefor.write("answer", "of last week, which was longer");
    let mut running = nefor.start(&["--json", "-o", "answer"]);
    running.tell("not json");
    running.tell(json!({"type": "prompt", "text": "hello"}));
    let failed = running.next_turn();
    assert_eq!(failed["status"], "error");
    running.tell(json!({"type": "prompt", "text": "hello?"}));
    let answered = running.next_turn();
    assert_eq!(answered["answer"], "better now");
    assert_ne!(answered["request_ids"], failed["request_ids"]);
    running.tell(json!({"type": "stop"}));
    let seen = running.ends();
    assert_eq!(seen.code(), Some(1), "{seen:?}");
    assert!(seen.stderr.contains("invalid control"), "{seen:?}");
    assert_eq!(nefor.read("answer"), "better now");
}

#[test]
fn a_closed_stdin_does_not_end_it_but_a_closed_terminal_does() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(REMEMBERS);
    let mut running = nefor.start(&["--json", "hello"]);
    running.hang_up();
    assert_eq!(running.next_turn()["answer"], "hello");
    running.signal(libc::SIGHUP);
    let seen = running.ends();
    assert_eq!(seen.code(), Some(129), "{seen:?}");
    let saved = nefor.saved(&seen.session());
    assert_eq!(saved.last().unwrap()["kind"], "sessions.session_end");
}

/// Who connects in the middle of an answer sees what there is already, and then the rest.
#[test]
fn a_socket_shows_the_conversation_and_takes_prompts() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(
        r#"local mock = require("libs.mock-provider")
        return { respond = function()
          assert(io.open("asked", "w")):write("\n"):close()
          return mock.text(("a long answer "):rep(100))
        end }"#,
    );
    let mut running = nefor.start(&["--json", "--control-socket", "control", "hello"]);
    nefor.wait_for_line("asked");
    // From here, since the whole path can be too long for a socket.
    env::set_current_dir(nefor.folder()).unwrap();
    let connect = || {
        let socket = UnixStream::connect("control").unwrap();
        let mut events = BufReader::new(socket.try_clone().unwrap());
        let screen = hear(&mut events, &mut String::new(), "");
        assert_eq!(screen["type"], "projection");
        assert!(screen["state"].to_string().contains("hello"), "{screen}");
        (socket, events)
    };
    // The answer goes on meanwhile, and no part of it may come before the projection.
    (0..30).for_each(|_| drop(connect()));
    let first = running.next_turn();

    let (mut socket, mut events) = connect();
    writeln!(socket, "{}", json!({"type": "prompt", "text": "again"})).unwrap();
    let second = hear(&mut events, &mut String::new(), "turn_finished");
    assert_ne!(second["request_ids"], first["request_ids"]);
    assert_eq!(running.next_turn(), second);
    writeln!(socket, "{}", json!({"type": "stop"})).unwrap();
    assert_eq!(running.ends().code(), Some(0));
    assert!(!nefor.path("control").exists());
}

#[test]
fn an_answer_that_cannot_be_written_ends_it_with_the_session_saved() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(REMEMBERS);
    fs::create_dir(nefor.path("answers")).unwrap();
    let mut running = nefor.start(&["--json", "-o", "answers/last"]);
    running.hear("ready");
    fs::remove_dir(nefor.path("answers")).unwrap();
    running.tell(json!({"type": "prompt", "text": "hello"}));
    let seen = running.ends();
    assert_eq!(seen.code(), Some(1), "{seen:?}");
    assert_eq!(seen.turn()["answer"], "hello");
    assert!(seen.stderr.contains("answers/last"), "{seen:?}");
    let saved = nefor.saved(&seen.session());
    assert_eq!(saved.last().unwrap()["kind"], "sessions.session_end");
}

#[test]
fn it_shows_what_the_commands_of_the_chat_say() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(REMEMBERS);
    let mut running = nefor.start(&["--json", "--screen"]);
    running.tell(json!({"type": "compact"}));
    running.hear("compaction is not supported by mock-plugin");
    running.tell(json!({"type": "usage"}));
    running.hear("Unavailable:");
    running.tell(json!({"type": "stop"}));
    let seen = running.ends();
    assert_eq!(seen.code(), Some(0), "{seen:?}");
}

/// Queue two prompts while the first answer is held. Equal answers to different turns
/// must both reach stdout, while the combined answer only appears once.
#[test]
fn prompts_read_together_get_one_answer() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(
        r#"local mock = require("libs.mock-provider")
        return { respond = function(request)
          local question = request.messages[#request.messages].content
          if question == "first" then
            assert(io.open("asked", "w")):write("ready\n"):close()
            while not io.open("release", "r") do mock.sleep(10) end
          else
            assert(question == "second\nthird", question)
          end
          return mock.text("same")
        end }"#,
    );
    nefor.hook(
        r#"return function(phase, value)
          if phase == "session-opening" then
            nefor.bus.on_event("chat.input.submit", function(entry)
              local body = nefor.json.decode(entry.payload).body
              assert(io.open("ids", "a")):write(body.submission_id, "\n"):close()
              if body.text == "third" then assert(io.open("release", "w")):close() end
            end)
          end
          return value
        end"#,
    );
    let running = nefor.start(&["--control-socket", "control", "first"]);
    nefor.wait_for_line("asked");
    env::set_current_dir(nefor.folder()).unwrap();
    let mut socket = UnixStream::connect("control").unwrap();
    let mut events = BufReader::new(socket.try_clone().unwrap());
    let mut next = |text| hear(&mut events, &mut String::new(), text);
    next("projection");
    for text in ["second", "third"] {
        writeln!(socket, "{}", json!({"type": "prompt", "text": text})).unwrap();
    }
    let first = next("turn_finished");
    let both = next("turn_finished");
    let submitted = nefor.read("ids");
    let ids: Vec<_> = submitted.lines().collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(first["request_ids"], json!([ids[0]]));
    assert_eq!(both["request_ids"], json!([ids[1], ids[2]]));
    assert_eq!(both["answer"], "same");
    writeln!(socket, "{}", json!({"type": "stop"})).unwrap();
    let seen = running.ends();
    assert_eq!(seen.code(), Some(0), "{seen:?}");
    assert_eq!(seen.stdout, "same\nsame\n");
}
