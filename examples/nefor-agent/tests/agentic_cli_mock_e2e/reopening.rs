//! A session that another nefor saved goes on: with what was said in it, and without doing again
//! what was done.

use super::{
    deadline,
    nefor::{messages, Nefor, OBEYS, REMEMBERS},
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

#[test]
fn a_conversation_goes_on_with_its_history_and_its_model() {
    if deadline::supervise() {
        return;
    }
    let mut nefor = Nefor::new(REMEMBERS);
    nefor.ask("another conversation").answer();
    let session = nefor.ask("hello").session();

    // Since then the config was changed to start with another model.
    fs::write(
        nefor.config("config/local.lua"),
        r#"return { provider = "other", model = "other-model",
          extra_providers = { { kind = "mock", name = "other", mock_script = "other.lua" } } }"#,
    )
    .unwrap();
    fs::write(
        nefor.config("other.lua"),
        r#"local mock = require("libs.mock-provider")
        return { respond = function() return mock.text("not the model of this session") end }"#,
    )
    .unwrap();
    let again = nefor.resume(&session, "again");
    assert_eq!(again.answer(), "hello / again");
    assert_eq!(again.session(), session);

    let last = nefor.exec(&["--one-shot", "resume", "--last", "and now?"]);
    assert_eq!(last.stdout, "hello / again / and now?\n", "{last:?}");
}

/// The model reads what the person has read, and nothing in the place of an answer that failed
/// before its first word.
#[test]
fn an_answer_that_failed_stays_as_far_as_it_was_read() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(
        r#"local mock = require("libs.mock-provider")
        return { respond = function(request)
          local asked = request.messages[#request.messages].content
          if asked == "fail" then return mock.error("no luck") end
          if asked == "break" then
            return mock.text("The first half, and then the rest.", { hold = function() error("no line") end })
          end
          local read = {}
          for _, message in ipairs(request.messages) do
            if message.role ~= "system" then read[#read + 1] = message.role .. ": " .. message.content end
          end
          return mock.text(table.concat(read, " / "))
        end }"#,
    );
    let failed = nefor.ask("break");
    assert_eq!(failed.code(), Some(1), "{failed:?}");
    let session = failed.session();
    assert_eq!(nefor.resume(&session, "fail").code(), Some(1));
    assert_eq!(
        nefor.resume(&session, "again").answer(),
        "user: break / assistant: The first half,  / user: fail / user: again"
    );
}

/// It says so instead of waiting for it, and the person can go on with another model.
#[test]
fn a_session_whose_provider_is_gone_says_so() {
    if deadline::supervise() {
        return;
    }
    let mut nefor = Nefor::new(REMEMBERS);
    fs::write(
        nefor.config("config/local.lua"),
        r#"return { provider = "gone", model = "its-model",
          extra_providers = { { kind = "mock", name = "gone", mock_script = "gone.lua" } } }"#,
    )
    .unwrap();
    fs::write(nefor.config("gone.lua"), REMEMBERS).unwrap();
    let gone = nefor.ask("said to a provider that goes away").session();
    fs::write(nefor.config("config/local.lua"), "return {}").unwrap();

    let refused = nefor.exec(&["--one-shot", "resume", &gone, "hello"]);
    assert_eq!((refused.code(), &*refused.stdout), (Some(1), ""));
    let told = r#"the provider "gone", which this config doesn't start"#;
    assert!(refused.stderr.contains(told), "{refused:?}");
    let model = ["--model", "mock-plugin/mock-model"];
    let resume = ["--one-shot", "resume", &gone, "hello"];
    let answered = nefor.exec(&[&model[..], &resume[..]].concat());
    let all = "said to a provider that goes away / hello\n";
    assert_eq!(answered.stdout, all, "{answered:?}");
}

#[test]
fn a_session_that_cannot_be_read_is_refused_and_left_as_it_is() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(REMEMBERS);
    let missing = nefor.exec(&["--one-shot", "resume", "no-such", "hello"]);
    assert_eq!((missing.code(), &*missing.stdout), (Some(2), ""));
    let told = "nefor: session 'no-such' does not exist\n";
    assert!(missing.stderr.starts_with(told), "{missing:?}");

    let session = nefor.ask("hello").session();
    let whole = nefor.read(nefor.journal(&session));
    // It was being written when the machine went down.
    let cut = &whole[..whole.len() - 10];
    nefor.write(nefor.journal(&session), cut);
    let refused = nefor.exec(&["--one-shot", "resume", &session, "again"]);
    assert_eq!((refused.code(), &*refused.stdout), (Some(2), ""));
    let told = "nefor: Session import failed: unterminated session JSONL line";
    assert!(refused.stderr.starts_with(told), "{refused:?}");
    assert_eq!(nefor.read(nefor.journal(&session)), cut);
}

#[test]
fn what_was_done_is_not_done_again() {
    if deadline::supervise() {
        return;
    }
    let mut nefor = Nefor::new(OBEYS);
    nefor.lead_may("write_file");
    nefor.write("notes.txt", "it was read before it was removed");
    let calls = json!([
        {"name": "read_file", "arguments": {"path": "notes.txt"}},
        {"name": "write_file", "arguments": {"path": "new.txt", "new_string": "written"}},
    ]);
    let first = nefor.ask(&calls.to_string());
    let results = first.answer();
    assert!(results.contains("it was read before"), "{results}");
    assert_eq!(nefor.read("new.txt"), "written");

    fs::remove_file(nefor.path("notes.txt")).unwrap();
    fs::remove_file(nefor.path("new.txt")).unwrap();
    nefor.model(
        r#"local mock = require("libs.mock-provider")
        return { respond = function(request)
          local results = {}
          for _, message in ipairs(request.messages) do
            if message.role == "tool" then results[#results + 1] = message.content end
          end
          return mock.text(nefor.json.encode(results))
        end }"#,
    );
    let again = nefor.resume(&first.session(), "what did you get?");
    assert_eq!(again.answer(), results);
    assert!(!nefor.path("new.txt").exists());

    // The calls of this nefor are not taken for those of the first.
    nefor.model(OBEYS);
    nefor.write("notes.txt", "something else");
    let third = nefor.resume(&first.session(), &calls.to_string());
    assert!(third.answer().contains("something else"), "{third:?}");
    let saved = nefor.saved(&first.session());
    let calls = saved
        .iter()
        .filter(|message| message["kind"] == "tool-gate.tool.invoke");
    let ids: BTreeSet<_> = calls
        .clone()
        .map(|call| call["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 4);
    // They say which call of the model each is, for a session that ends before one is allowed.
    for call in calls {
        assert!(call["invocation"]["tool_call_id"].is_string(), "{call}");
    }

    // The text of a file goes to the conversation, and not to everybody who listens to tools.
    for message in &saved {
        let kind = message["kind"].as_str().unwrap();
        if kind.starts_with("tool.") || kind.starts_with("action.") {
            let text = message.to_string();
            assert!(!text.contains("it was read before"), "{message}");
        }
    }
}

/// A session that is opened every day must not grow by more than what is said in it.
#[test]
fn every_opening_adds_the_same_few_rows() {
    if deadline::supervise() {
        return;
    }
    let nefor = Nefor::new(
        r#"local mock = require("libs.mock-provider")
        return { respond = function() return mock.text("yes") end }"#,
    );
    let session = nefor.ask("hello").session();
    let mut before = nefor.read(nefor.journal(&session));
    let mut openings = Vec::new();
    for _ in 0..3 {
        nefor.resume(&session, "hello").answer();
        let after = nefor.read(nefor.journal(&session));
        let added = after.strip_prefix(&before).unwrap();
        let longest = added.lines().map(str::len).max().unwrap();
        // The lead's graph, compiled, is about ten times this.
        assert!(longest < 64 * 1024, "a row of {longest} bytes");
        let mut kinds = BTreeMap::new();
        for message in messages(added) {
            let kind = message["kind"].as_str().unwrap().to_owned();
            assert!(!kind.ends_with("_lost"), "nothing was lost: {message}");
            *kinds.entry(kind).or_insert(0) += 1;
        }
        openings.push(kinds);
        before = after;
    }
    assert_eq!(openings[0], openings[1]);
    assert_eq!(openings[0], openings[2]);
}
