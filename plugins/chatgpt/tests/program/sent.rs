//! What the program asks for an answer.

use serde_json::{json, Value};

use crate::program::{completed, gives, kinds, made, says, whole, Asked, Program};

const WIRE_NAME: &str = "__nefor_dd32cdf50e1f53f300ca9a32d1b945c4a34a4b5f81be4f18d0bb9ebb";
const SESSION: &str = "783490cf-89c4-852a-98f0-8822653966f9";
const THREAD: &str = "e7dfd688-c0bd-8025-8998-bed31704b60a";

async fn sent(request: Value) -> Asked {
    let mut program = Program::start().await;
    let (mut asked, heard) = program.converse(request, &[says("ok")]).await;
    assert_eq!(heard.last().unwrap()["text"], "ok", "{heard:?}");
    asked.remove(0)
}

async fn input(messages: Value) -> Value {
    sent(json!({"messages": messages})).await.json()["input"].take()
}

fn text(role: &str, text: &str) -> Value {
    let kind = if role == "user" {
        "input_text"
    } else {
        "output_text"
    };
    json!({"type": "message", "role": role, "content": [{"type": kind, "text": text}]})
}

fn call(id: &str) -> Value {
    json!({"type": "function_call", "name": "look", "arguments": "{}", "call_id": id})
}

fn result(id: &str, output: &str) -> Value {
    json!({"type": "function_call_output", "call_id": id, "output": output})
}

#[tokio::test]
async fn a_request_looks_like_one_of_codex() {
    let asked = sent(json!({})).await;
    let version = env!("CARGO_PKG_VERSION");
    let expected = [
        "POST /responses HTTP/1.1",
        "authorization: Bearer token",
        "originator: nefor_cli_rs",
        "x-codex-installation-id: installation",
        "accept: text/event-stream",
        "accept-encoding: identity",
        &format!("user-agent: nefor-chatgpt-provider/{version}"),
        &format!("session-id: {SESSION}"),
        &format!("thread-id: {THREAD}"),
        "content-type: application/json",
    ];
    let head: Vec<_> = asked.head.lines().take(expected.len()).collect();
    assert_eq!(head, expected);
    let expected = json!({
        "model": "small",
        "input": [text("user", "hi")],
        "tools": [],
        "tool_choice": "auto",
        "parallel_tool_calls": true,
        "reasoning": {"summary": "concise"},
        "store": false,
        "stream": true,
        "include": ["reasoning.encrypted_content"],
        "prompt_cache_key": THREAD,
    });
    assert_eq!(asked.json(), expected);
}

#[tokio::test]
async fn everything_a_request_can_ask_for() {
    let schema = json!({"type": "object", "properties": {"a": {"type": "string"}}});
    let parameters = json!({"type": "object", "properties": {"path": {"type": "string"}}});
    let messages = json!([
        {"role": "system", "content": "Be kind."}, {"role": "user", "content": "hi"},
        {"role": "system", "content": "Be brief."},
    ]);
    let tools = json!([
        {"name": "read.file", "description": "Reads. ", "parameters": parameters}, {"name": "look"},
    ]);
    let request = json!({
        "messages": messages, "tools": tools, "output_schema": schema,
        "reasoning_effort": "high", "options": {"service_tier": "fast"},
    });
    let body = sent(request).await.json();
    assert_eq!(body["instructions"], "Be kind.\n\nBe brief.");
    assert_eq!(body["input"], json!([text("user", "hi")]));
    let reasoning = json!({"effort": "high", "summary": "concise"});
    assert_eq!(body["reasoning"], reasoning);
    assert_eq!(body["service_tier"], "priority");
    let format =
        json!({"type": "json_schema", "name": "mag_output", "strict": true, "schema": schema});
    assert_eq!(body["text"], json!({"format": format}));
    let tools = json!([
        {"type": "function", "name": WIRE_NAME, "description": "Reads. ", "parameters": parameters, "strict": false},
        {"type": "function", "name": "look", "description": "", "parameters": {}, "strict": false},
    ]);
    assert_eq!(body["tools"], tools);
}

#[tokio::test]
async fn an_effort_can_be_written_in_several_ways() {
    let mut program = Program::start().await;
    for (written, sent) in [
        ("off", "none"),
        ("X-High", "xhigh"),
        ("Low", "low"),
        ("new", "new"),
    ] {
        let request = json!({"reasoning_effort": written});
        let (asked, _) = program.converse(request, &[says("ok")]).await;
        assert_eq!(asked[0].json()["reasoning"]["effort"], sent);
    }
}

/// The service finds what it has cached of a conversation by its IDs, so they must not change
/// from one version to the next.
#[tokio::test]
async fn the_requests_of_a_conversation_have_the_same_ids() {
    fn ids(asked: &Asked) -> [String; 2] {
        let ids = ["session-id", "thread-id"].map(|name| asked.header(name).unwrap().to_owned());
        assert_eq!(asked.json()["prompt_cache_key"], ids[1]);
        ids
    }
    let mut program = Program::start().await;
    let mut seen = Vec::new();
    for conversation in [json!("talk"), json!("other"), Value::Null, Value::Null] {
        let request = json!({"conversation": conversation});
        let (asked, _) = program.converse(request, &[says("ok")]).await;
        seen.push(ids(&asked[0]));
    }
    assert_eq!(seen[0], [SESSION, THREAD]);
    assert_ne!(seen[0], seen[1]);
    assert_ne!(seen[2], seen[3], "each without a name is one of its own");

    let messages = json!([{"role": "user", "content": "hi"}]);
    let compact = json!({"model": "small", "conversation": "talk", "messages": messages});
    program.request("compaction.request", "2", compact).await;
    assert_eq!(ids(&program.service.asked().await), seen[0]);
    let look = json!({"model": "small", "conversation": "talk", "commands": {"open": [{}]}});
    program.request("web.request", "3", look).await;
    assert_eq!(program.service.asked().await.json()["id"], SESSION);
}

/// The service refuses a call without a result, and a result without a call.
#[tokio::test]
async fn every_call_has_one_result_and_every_result_a_call() {
    let calls = |id: &str| json!({"role": "assistant", "tool_calls": [{"id": id, "name": "look", "arguments": {}}]});
    let got =
        |id: &str, content: Value| json!({"role": "tool", "tool_call_id": id, "content": content});
    let two = json!([
        {"id": "c", "name": "look", "arguments": "{\"b\": 1, \"a\":2}"},
        {"id": "d", "name": "look", "arguments": {}},
    ]);
    let messages = json!([
        got("gone", json!("late")),
        calls("a"),
        got("a", json!("first")),
        got("a", json!("second")),
        calls("b"),
        {"role": "user", "content": "stop"},
        got("b", json!("late")),
        {"role": "assistant", "content": "Two.", "tool_calls": two},
        got("d", json!({"lines": 2})),
        {"role": "assistant", "content": ""},
        {"role": "system", "content": "Go on."},
        calls("e"),
    ]);
    let interrupted = "Tool call was interrupted before producing output.";
    let mut c = call("c");
    c["arguments"] = "{\"b\":1,\"a\":2}".into();
    let expected = json!([
        call("a"),
        result("a", "first"),
        call("b"),
        result("b", interrupted),
        text("user", "stop"),
        text("assistant", "Two."),
        c,
        call("d"),
        result("d", r#"{"lines":2}"#),
        text("assistant", ""),
        result("c", interrupted),
        call("e"),
        result("e", interrupted),
    ]);
    assert_eq!(input(messages).await, expected);
}

/// The result of a tool is text for the service, so an image needs a message.
#[tokio::test]
async fn an_image_follows_the_result_that_it_came_with() {
    let image =
        json!({"type": "media", "media_type": "image/png", "filename": "x.png", "data": "abc"});
    let nameless = json!({"type": "media", "media_type": "image/png", "data": "abc"});
    let sound = json!({"type": "media", "media_type": "audio/wav", "data": "abc"});
    let page = json!({"type": "page", "media_type": "image/png", "data": "abc"});
    for (content, name) in [
        (image.clone(), Some("x.png")),
        (json!(image.to_string()), Some("x.png")),
        (nameless, Some("image")),
        (sound, None),
        (page, None),
    ] {
        let messages = json!([
            {"role": "assistant", "tool_calls": [{"id": "c", "name": "look", "arguments": {}}]},
            {"role": "tool", "tool_call_id": "c", "content": content},
        ]);
        let input = input(messages).await;
        let Some(name) = name else {
            assert_eq!(input, json!([call("c"), result("c", &content.to_string())]));
            continue;
        };
        let output =
            format!("Image result attached in the next input message: {name} (image/png).");
        let about = format!("Image returned by tool call c: {name} (image/png). Use this image to answer the user's request.");
        let shown = json!({"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": about},
            {"type": "input_image", "image_url": "data:image/png;base64,abc"},
        ]});
        assert_eq!(input, json!([call("c"), result("c", &output), shown]));
    }
}

/// Reasoning is sealed, and the service wants it back where it was, before the call that it
/// led to. It refuses the ID of a search it made itself.
#[tokio::test]
async fn what_a_model_made_goes_back_to_it_as_it_was() {
    let reasoning = json!({"type": "reasoning", "id": "rs", "encrypted_content": "sealed",
        "summary": [{"type": "summary_text", "text": "S"}]});
    let message = text("assistant", "Look.");
    let wire_call = json!({"type": "function_call", "id": "fc", "name": WIRE_NAME,
        "arguments": "{ }", "call_id": "c"});
    let search =
        json!({"type": "web_search_call", "status": "completed", "action": {"type": "search"}});
    let long = |item: &Value, more: Value| {
        let mut item = item.clone();
        let more = more.as_object().unwrap().clone();
        item.as_object_mut().unwrap().extend(more);
        item
    };
    let long_message = json!({"type": "message", "id": "msg", "status": "completed", "role": "assistant",
        "content": [{"type": "output_text", "text": "Look.", "annotations": [], "logprobs": []}]});
    let answer = whole(&[
        made(3, long(&search, json!({"id": "ws"}))),
        made(
            0,
            long(&reasoning, json!({"content": null, "status": "completed"})),
        ),
        made(1, long_message),
        made(2, long(&wire_call, json!({"status": "completed"}))),
        completed(),
    ]);
    let mut program = Program::start().await;
    let tools = json!({"tools": [{"name": "read.file"}]});
    let (_, heard) = program.converse(tools, &[answer]).await;
    assert_eq!(kinds(&heard), ["usage", "tool_call", "completed"]);
    assert_eq!(heard[1]["name"], "read.file");
    let context = &heard[2]["provider_context"];
    assert_eq!(context["artifact"]["items"][2]["name"], "read.file");

    let history = |context: &Value| {
        json!({"messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "in words", "provider_context": context},
            {"role": "tool", "tool_call_id": "c", "content": "found"},
        ]})
    };
    let (asked, _) = program.converse(history(context), &[says("ok")]).await;
    let hi = text("user", "hi");
    let expected = json!([
        hi,
        reasoning,
        message,
        wire_call,
        search,
        result("c", "found")
    ]);
    assert_eq!(asked[0].json()["input"], expected);

    // Another one can't read it.
    for field in ["provider", "model", "format"] {
        let mut foreign = context.clone();
        foreign[field] = "other".into();
        let (asked, _) = program.converse(history(&foreign), &[says("ok")]).await;
        let expected = json!([hi, text("assistant", "in words")]);
        assert_eq!(asked[0].json()["input"], expected, "{field}");
    }
}

#[tokio::test]
async fn a_checkpoint_comes_before_the_messages() {
    let checkpoint = json!({"type": "compaction", "encrypted_content": "sealed"});
    let body = sent(json!({"checkpoint": [checkpoint]})).await.json();
    assert_eq!(body["input"], json!([checkpoint, text("user", "hi")]));
}

#[tokio::test]
async fn a_request_that_makes_no_sense_asks_nothing() {
    let call = json!({"id": "c", "name": "look", "arguments": "no JSON"});
    let calls = json!([{"role": "assistant", "tool_calls": [call]}]);
    let mut program = Program::start().await;
    for (request, message) in [
        (json!({"model": null}), "names no model"),
        (
            json!({"options": {"service_tier": "slow"}}),
            "only `service_tier` can be set, to `fast`",
        ),
        (
            json!({"options": {"service_tier": "fast", "more": 1}}),
            "only `service_tier` can be set",
        ),
        (
            json!({"messages": [{"role": "narrator", "content": "x"}]}),
            "unknown role `narrator`",
        ),
        (
            json!({"messages": calls}),
            "tool call `c` are not a JSON object",
        ),
        (
            json!({"tools": [{"name": "look"}, {"name": "look"}]}),
            "two tools of the request are called `look`",
        ),
        (
            json!({"tools": [{"name": "read.file"}, {"name": WIRE_NAME}]}),
            "two tools of the request",
        ),
    ] {
        let (_, heard) = program.converse(request, &[]).await;
        assert_eq!(kinds(&heard), ["failed"]);
        let said = heard[0]["message"].as_str().unwrap();
        assert!(said.contains(message), "{said}");
    }
    program.request("no.such.request", "1", json!({})).await;
    assert_eq!(program.last().await["kind"], "failed");
}

/// The service takes letters, digits, `_` and `-`, and 64 of them at most.
#[tokio::test]
async fn a_tool_has_a_name_that_the_service_takes() {
    let fits = "a-_Z".repeat(16);
    let long = fits.clone() + "9";
    let mut program = Program::start().await;
    for (name, kept) in [
        (&*fits, true),
        (&*long, false),
        ("инструмент", false),
        ("a b", false),
    ] {
        program.ask("1", json!({"tools": [{"name": name}]})).await;
        let mut asked = program.service.asked().await;
        let wire = asked.json()["tools"][0]["name"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(wire == name, kept, "{name}");
        let taken = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
        assert!(wire.len() <= 64 && wire.bytes().all(taken), "{wire}");
        let call = json!({"type": "function_call", "id": "fc", "name": wire, "arguments": "{}", "call_id": "c"});
        asked.answer(&whole(&[made(0, call), completed()])).await;
        assert_eq!(program.hear_all().await[1]["name"], name);
    }
}

#[tokio::test]
async fn a_model_calls_one_tool_at_a_time_if_the_list_says_so() {
    let mut program = Program::start().await;
    program.request("models.list", "list", json!({})).await;
    let serial = json!({"slug": "small", "supports_parallel_tool_calls": false});
    let models = gives(json!({"models": [serial, {"slug": "large"}]}));
    program.service.answer(&[models]).await;
    program.last().await;
    for (model, parallel) in [("small", false), ("large", true), ("unheard-of", true)] {
        let request = json!({"model": model});
        let (asked, _) = program.converse(request, &[says("ok")]).await;
        assert_eq!(asked[0].json()["parallel_tool_calls"], parallel, "{model}");
    }
}
