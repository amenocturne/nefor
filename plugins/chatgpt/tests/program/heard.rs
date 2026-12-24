//! What the program writes about an answer.

use serde_json::{json, Value};

use crate::program::{completed, frame, kinds, made, said, says, stream, whole, Answer, Program};

/// All that the program writes about this answer to a request.
async fn heard(request: Value, answer: Answer) -> Vec<Value> {
    let mut program = Program::start().await;
    program.converse(request, &[answer]).await.1
}

fn summary(delta: &str) -> Value {
    json!({"type": "response.reasoning_summary_text.delta", "item_id": "rs", "output_index": 0,
        "summary_index": 0, "delta": delta})
}

fn call(name: &str, arguments: &str) -> Value {
    json!({"type": "function_call", "id": "fc", "call_id": "c", "name": name, "arguments": arguments})
}

/// How an answer ends that used so many tokens.
fn completed_with(input: u64, output: u64, more: Value) -> Value {
    let mut usage =
        json!({"input_tokens": input, "output_tokens": output, "total_tokens": input + output});
    let more = more.as_object().unwrap().clone();
    usage.as_object_mut().unwrap().extend(more);
    json!({"type": "response.completed", "response": {"service_tier": "priority", "usage": usage}})
}

#[tokio::test]
async fn an_answer_streams_and_ends_with_everything_it_said() {
    let details = json!({"input_tokens_details": {"cached_tokens": 60, "cache_write_tokens": 3},
        "output_tokens_details": {"reasoning_tokens": 5}});
    let message = json!({"type": "message", "role": "assistant",
        "content": [{"type": "output_text", "text": "Hello!"}]});
    let answer = whole(&[
        json!({"type": "response.created", "response": {"id": "resp"}}),
        summary("**Plan**Think"),
        summary("ing."),
        json!({"type": "response.a_new_thing"}),
        said("Hello"),
        said("!"),
        made(0, message.clone()),
        made(1, call("look", "{\"a\": 1}")),
        completed_with(100, 20, details),
    ]);
    let heard = heard(json!({"tools": [{"name": "look"}]}), answer).await;
    let measured = json!({"kind": "completed_response", "total_tokens": 120, "input_tokens": 100, "output_tokens": 20});
    let usage = json!({
        "billing_components": [{
            "usage_available": true, "input_tokens": 100, "output_tokens": 20,
            "input_tokens_include_cache_read": true, "cache_read_input_tokens": 60,
            "cache_write_input_tokens": 3, "reasoning_tokens": 5, "service_tier": "priority",
        }],
        "billing_components_complete": true, "aggregate_totals_exact": true,
        "context_input_tokens": 100, "prompt_tokens": 100, "input_tokens": 100,
        "completion_tokens": 20, "output_tokens": 20, "total_tokens": 120,
        "input_tokens_include_cache_read": true, "cache_read_input_tokens": 60,
        "cache_write_input_tokens": 3, "reasoning_tokens": 5,
    });
    let context = json!({
        "provider": "lab", "format": "chatgpt.responses.output_items.v1", "model": "small",
        "artifact": {"kind": "responses.output_items", "opaque": true, "items": [message, call("look", "{\"a\": 1}")]},
    });
    let expected = [
        json!({"kind": "reasoning_delta", "text": "1. Plan\n"}),
        json!({"kind": "reasoning_delta", "text": "   Think"}),
        json!({"kind": "reasoning_delta", "text": "ing."}),
        json!({"kind": "text_delta", "text": "Hello"}),
        json!({"kind": "text_delta", "text": "!"}),
        json!({"kind": "usage", "model": "small", "usage": usage, "latest_response_usage": measured}),
        json!({"kind": "tool_call", "id": "c", "name": "look", "arguments": {"a": 1}}),
        json!({"kind": "completed", "model": "small", "text": "Hello!", "reasoning": "1. Plan\n   Thinking.",
            "finish_reason": "tool_calls", "latest_response_usage": measured, "provider_context": context}),
    ];
    assert_eq!(heard, expected);
}

/// The service writes the titles and texts of its steps without a line break in between.
#[tokio::test]
async fn reasoning_streams_as_a_numbered_list() {
    for (deltas, expected) in [
        (
            &["**Look**\n\nAt a\nthing.", "**Then** act", "**Done**"][..],
            "1. Look\n   At a\n   thing.\n2. Then\n   act\n3. Done\n",
        ),
        // In pieces that break a mark.
        (
            &["*", "*Lo", "ok*", "* a * b", " *", "*Go**"],
            "1. Look\n   a * b\n2. Go\n",
        ),
        (&["No title"], "   No title"),
        (&["**Half a ti"], "1. Half a ti\n"),
        (&["****", "**A**", "  ", "**B**"], "1. A\n2. B\n"),
    ] {
        let mut events: Vec<_> = deltas.iter().map(|delta| summary(delta)).collect();
        events.push(completed());
        let heard = heard(json!({}), whole(&events)).await;
        let texts = heard
            .iter()
            .filter(|event| event["kind"] == "reasoning_delta");
        let streamed: String = texts.map(|event| event["text"].as_str().unwrap()).collect();
        assert_eq!(streamed, expected, "{deltas:?}");
        assert_eq!(heard.last().unwrap()["reasoning"], expected);
    }
    let plain = json!({"type": "response.reasoning_text.delta", "delta": "**plain**"});
    let heard = heard(json!({}), whole(&[summary("**Half"), plain, completed()])).await;
    assert_eq!(heard.last().unwrap()["reasoning"], "1. Half\n**plain**");
}

/// Half of an answer that follows a schema is of no use.
#[tokio::test]
async fn an_answer_with_a_schema_comes_as_a_whole() {
    let request = json!({"output_schema": {"type": "object"}});
    let heard = heard(request, whole(&[said("{\"a\":"), said("1}"), completed()])).await;
    assert_eq!(kinds(&heard), ["usage", "completed"]);
    assert_eq!(heard[1]["text"], "{\"a\":1}");
}

#[tokio::test]
async fn an_answer_can_end_at_a_limit() {
    let incomplete = |response: Value| json!({"type": "response.incomplete", "response": response});
    let usage = json!({"input_tokens": 1, "output_tokens": 2});
    let details = json!({"reason": "max_output_tokens"});
    let cut = json!({"incomplete_details": details, "usage": usage});
    for (response, reason) in [(cut, "max_output_tokens"), (json!({}), "incomplete")] {
        let known = response.get("usage").is_some();
        let heard = heard(json!({}), whole(&[said("Hel"), incomplete(response)])).await;
        assert_eq!(kinds(&heard), ["text_delta", "usage", "completed"]);
        assert_eq!(heard[1]["usage"]["billing_components_complete"], known);
        assert_eq!(heard[2]["finish_reason"], reason);
        assert_eq!(heard[2]["text"], "Hel");
        assert!(
            heard[2].get("latest_response_usage").is_none(),
            "that is of whole answers"
        );
    }
}

/// The attempts that broke off cost something too.
#[tokio::test]
async fn the_usage_is_the_sum_of_all_attempts_or_unknown() {
    let overloaded = |usage: Value| {
        whole(&[json!({"type": "response.failed", "response": {
            "error": {"code": "server_is_overloaded"}, "usage": usage}})])
    };
    let small = json!({"input_tokens": 1, "output_tokens": 2, "input_tokens_details": {"cached_tokens": 1}});
    let good = || {
        whole(&[completed_with(
            10,
            20,
            json!({"input_tokens_details": {"cached_tokens": 3}}),
        )])
    };
    let mut program = Program::start().await;

    let answers = [overloaded(small), good()];
    let (_, heard) = program.converse(json!({}), &answers).await;
    let usage = &heard[1]["usage"];
    assert_eq!(usage["billing_components"][0]["input_tokens"], 1);
    assert_eq!(usage["billing_components"][1]["input_tokens"], 10);
    let sums = [
        "input_tokens",
        "output_tokens",
        "total_tokens",
        "cache_read_input_tokens",
    ];
    assert_eq!(
        sums.map(|field| usage[field].as_u64().unwrap()),
        [11, 22, 33, 4]
    );
    assert_eq!(usage["context_input_tokens"], 10);
    assert!(
        usage.get("reasoning_tokens").is_none(),
        "no answer said any"
    );
    assert_eq!(heard[2]["latest_response_usage"]["total_tokens"], 30);

    // One that did not say it, and one that never got an answer.
    let missing = json!({"usage_available": false});
    for first in [overloaded(Value::Null), Answer::Whole(String::new())] {
        let (_, heard) = program.converse(json!({}), &[first, good()]).await;
        let usage = &heard[1]["usage"];
        assert_eq!(usage["billing_components"][0], missing);
        assert_eq!(usage["billing_components_complete"], false);
        assert_eq!(usage["aggregate_totals_exact"], false);
        assert!(
            sums.iter().all(|field| usage.get(*field).is_none()),
            "{usage}"
        );
        assert_eq!(usage["context_input_tokens"], 10);
    }
}

#[tokio::test]
async fn an_answer_that_makes_no_sense_fails_and_no_tool_runs() {
    let refusal = json!({"type": "message", "role": "assistant",
        "content": [{"type": "refusal", "refusal": "I can't help with that."}]});
    let look = || made(0, call("look", "{}"));
    let broken = stream(&[look()]) + "data: {oops\n\n";
    for (answer, message) in [
        (
            whole(&[look(), made(1, refusal), completed()]),
            "the model refused: I can't help with that.",
        ),
        (
            whole(&[look(), made(1, call("invented", "{}")), completed()]),
            "the model called `invented`, which it was not given",
        ),
        (Answer::Whole(broken), "could not parse the answer: "),
        (
            whole(&[
                look(),
                json!({"type": "response.output_text.delta"}),
                completed(),
            ]),
            "could not parse the answer: ",
        ),
    ] {
        let heard = heard(json!({"tools": [{"name": "look"}]}), answer).await;
        assert_eq!(kinds(&heard), ["usage", "failed"]);
        let said = heard[1]["message"].as_str().unwrap();
        assert!(said.starts_with(message), "{said}");
        assert_eq!(heard[1]["model"], "small");
    }
}

#[tokio::test]
async fn the_arguments_of_a_call_come_as_the_model_wrote_them() {
    for (arguments, expected) in [
        ("{\"n\": 1}", json!({"n": 1})),
        ("{\"n\": ", json!("{\"n\": ")),
        ("", json!("")),
    ] {
        let answer = whole(&[made(0, call("look", arguments)), completed()]);
        let heard = heard(json!({"tools": [{"name": "look"}]}), answer).await;
        assert_eq!(heard[1]["arguments"], expected);
    }
}

#[tokio::test]
async fn an_answer_says_what_is_left_of_the_plan() {
    let headers = "\r\nx-codex-primary-used-percent: 40.5\r\nx-codex-primary-window-minutes: 300\
        \r\nx-codex-primary-reset-at: 1700000000\r\nx-codex-secondary-used-percent: 7\r\n";
    let answer = stream(&[completed()]).replacen("\r\n", headers, 1);
    let heard = heard(json!({}), Answer::Whole(answer)).await;
    let windows = json!([
        {"id": "primary", "used_percent": 40.5, "window_seconds": 18000, "reset_at": 1_700_000_000},
        {"id": "secondary", "used_percent": 7.0},
    ]);
    assert_eq!(heard[0], json!({"kind": "limits", "windows": windows}));
    assert_eq!(kinds(&heard), ["limits", "usage", "completed"]);
}

#[tokio::test]
async fn an_answer_can_come_in_any_pieces() {
    let mut program = Program::start().await;
    program.ask("1", json!({})).await;
    let mut asked = program.service.asked().await;
    asked.write(&stream(&[])).await;
    let events = frame(&said("ö")) + ": a comment\n\n" + &frame(&completed());
    for piece in events.replace('\n', "\r\n").as_bytes().chunks(7) {
        use tokio::io::AsyncWriteExt;
        asked.socket.write_all(piece).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    assert_eq!(program.last().await["text"], "ö");
    let (_, heard) = program.converse(json!({}), &[says("")]).await;
    assert!(heard.last().unwrap().get("provider_context").is_none());
}
