//! What the program makes of the answers of services.

use serde_json::{json, Value};

use crate::program::{delta, finish, heard, http, kind, says, stream, Answer, Program};

fn completed(fields: Value) -> Value {
    let mut event = json!({"kind": "completed", "text": "", "reasoning": "", "finish_reason": "stop", "model": "small"});
    event
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    event
}

#[tokio::test]
async fn text_arrives_piece_by_piece_and_then_whole() {
    let chunks = [
        // OpenAI and Groq have an ID and `usage: null` in every chunk.
        json!({"id": "gen-1", "choices": [{"delta": {"role": "assistant", "content": ""}}], "usage": null}),
        json!({"id": "gen-1", "choices": [{"delta": {"content": "Hel"}}], "usage": null}),
        json!({"id": "gen-1", "choices": [{"delta": {"content": "lö"}}], "usage": null}),
        json!({"id": "gen-1", "choices": [{"delta": {}, "finish_reason": "stop"}], "usage": null}),
        // OpenRouter adds the price.
        json!({"id": "gen-1", "choices": [], "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5,
            "cost": 0.01, "prompt_tokens_details": {"cached_tokens": 1}}}),
    ];
    let expected = [
        json!({"kind": "text_delta", "text": "Hel"}),
        json!({"kind": "text_delta", "text": "lö"}),
        json!({"kind": "usage", "model": "small", "completion_id": "gen-1", "usage": {
            "prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5,
            "extensions": {"cost": 0.01, "prompt_tokens_details": {"cached_tokens": 1}}}}),
        completed(json!({"text": "Hellö", "completion_id": "gen-1"})),
    ];
    let answer = stream(&chunks) + "data: [DONE]\n\n";
    assert_eq!(heard(&answer).await, expected);

    // Some end their lines like HTTP does, and the network cuts anywhere.
    let mut program = Program::start().await;
    program.ask("1", json!({})).await;
    let mut asked = program.service.asked().await;
    asked.socket.set_nodelay(true).unwrap();
    use tokio::io::AsyncWriteExt;
    for piece in answer
        .replace("\n", "\r\n")
        .replace("\r\r", "\r")
        .as_bytes()
        .chunks(5)
    {
        asked.socket.write_all(piece).await.unwrap();
        tokio::task::yield_now().await;
    }
    drop(asked);
    assert_eq!(program.hear_all().await, expected);
}

#[tokio::test]
async fn an_answer_can_end_for_other_reasons() {
    for reason in ["length", "content_filter"] {
        let heard = heard(&stream(&[delta(json!({"content": "x"})), finish(reason)])).await;
        assert_eq!(
            heard[1],
            completed(json!({"text": "x", "finish_reason": reason}))
        );
    }
}

/// `reasoning` is what Ollama and Groq send, `reasoning_content` vLLM.
#[tokio::test]
async fn reasoning_is_kept_apart_under_the_name_that_the_service_gave_it() {
    for field in ["reasoning", "reasoning_content"] {
        let mut program = Program::start().await;
        let answer = stream(&[
            delta(json!({field: "Hm, "})),
            delta(json!({field: "well."})),
            delta(json!({"content": "Yes"})),
            finish("stop"),
        ]);
        let (_, heard) = program.converse(json!({}), &[Answer::Whole(answer)]).await;
        let context = json!({"provider": "lab", "base_url": program.service.address(), "model": "small",
            "format": "openai-chat-reasoning-v1", "artifact": {field: "Hm, well."}});
        assert_eq!(
            heard,
            [
                json!({"kind": "reasoning_delta", "text": "Hm, "}),
                json!({"kind": "reasoning_delta", "text": "well."}),
                json!({"kind": "reasoning_end", "text": "Hm, well."}),
                json!({"kind": "text_delta", "text": "Yes"}),
                completed(
                    json!({"text": "Yes", "reasoning": "Hm, well.", "provider_context": context})
                ),
            ]
        );
    }
}

#[tokio::test]
async fn reasoning_ends_also_without_text_after_it() {
    let heard = heard(&stream(&[
        delta(json!({"reasoning": "Hm."})),
        finish("length"),
    ]))
    .await;
    assert_eq!(heard[1], json!({"kind": "reasoning_end", "text": "Hm."}));
    assert_eq!(heard.len(), 3);
}

/// vLLM, for a while, sent the same text under both names.
#[tokio::test]
async fn reasoning_under_two_names_counts_once() {
    let both = delta(json!({"reasoning": "Hm.", "reasoning_content": "Hm."}));
    let heard = heard(&stream(&[both, finish("stop")])).await;
    assert_eq!(heard[2]["reasoning"], "Hm.");
    assert_eq!(
        heard[2]["provider_context"]["artifact"],
        json!({"reasoning_content": "Hm."})
    );
}

/// Ollama, with some models that think.
#[tokio::test]
async fn a_closing_tag_in_front_of_the_text_is_removed() {
    let answer = stream(&[
        delta(json!({"reasoning": "Hm."})),
        delta(json!({"content": "\n</think>\n\n"})),
        delta(json!({"content": "Yes"})),
        delta(json!({"content": "</think>"})),
        finish("stop"),
    ]);
    assert_eq!(heard(&answer).await.last().unwrap()["text"], "Yes</think>");
}

/// OpenRouter. A service behind it checks the signature of a block against its whole text.
#[tokio::test]
async fn pieces_of_a_reasoning_block_become_one_again() {
    let pieces = [
        json!([{"type": "reasoning.text", "text": "The", "index": 0, "format": "v1", "signature": null, "new": 1}]),
        json!([{"type": "reasoning.text", "text": " repo", "index": 0, "id": ""}]),
        json!([{"type": "reasoning.text", "signature": "signed", "index": 0, "id": "a"}]),
        // Another block: another ID, another kind, or a kind that has no pieces.
        json!([{"type": "reasoning.text", "text": "More", "index": 0, "id": "b"}]),
        json!([{"type": "reasoning.summary", "summary": "In", "index": 0, "id": "b"}]),
        json!([{"type": "reasoning.summary", "summary": " short", "index": 0}]),
        json!([{"type": "reasoning.encrypted", "data": "x"}, {"type": "reasoning.encrypted", "data": "x"}]),
    ];
    let mut chunks = vec![delta(json!({"reasoning": "The repo"}))];
    chunks.extend(pieces.map(|details| delta(json!({"reasoning_details": details}))));
    chunks.push(finish("stop"));
    let heard = heard(&stream(&chunks)).await;
    let completed = heard.last().unwrap();
    assert_eq!(completed["reasoning"], "The repo");
    assert_eq!(
        completed["provider_context"]["artifact"],
        json!({"reasoning_details": [
            {"type": "reasoning.text", "text": "The repo", "index": 0, "format": "v1", "signature": "signed", "new": 1, "id": "a"},
            {"type": "reasoning.text", "text": "More", "index": 0, "id": "b"},
            {"type": "reasoning.summary", "summary": "In short", "index": 0, "id": "b"},
            {"type": "reasoning.encrypted", "data": "x"},
            {"type": "reasoning.encrypted", "data": "x"},
        ]})
    );
}

#[tokio::test]
async fn tool_calls_are_put_together_from_their_pieces() {
    let piece = |index: u64, id: Value, name: Value, arguments: &str| {
        let function = json!({"name": name, "arguments": arguments});
        // OpenRouter has empty text beside them.
        delta(
            json!({"content": "", "tool_calls": [{"index": index, "id": id, "type": "function", "function": function}]}),
        )
    };
    let chunks = [
        piece(1, "c2".into(), "write".into(), ""),
        piece(0, "c1".into(), "look".into(), r#"{"at": "#),
        piece(1, Value::Null, Value::Null, "no JSON"),
        piece(0, Value::Null, Value::Null, r#"["ö"]}"#),
        finish("tool_calls"),
    ];
    assert_eq!(
        heard(&stream(&chunks)).await,
        [
            json!({"kind": "tool_call", "id": "c1", "name": "look", "arguments": {"at": ["ö"]}}),
            json!({"kind": "tool_call", "id": "c2", "name": "write", "arguments": "no JSON"}),
            completed(json!({"finish_reason": "tool_calls"})),
        ]
    );
}

/// Ollama sends everything in one chunk.
#[tokio::test]
async fn one_chunk_can_say_everything() {
    let call = json!({"index": 0, "id": "c", "type": "function", "function": {"name": "look", "arguments": "{}"}});
    let chunk = json!({"choices": [{"delta": {"content": "Hi", "reasoning": "Hm", "tool_calls": [call]},
        "finish_reason": "tool_calls"}], "usage": {"total_tokens": 5}});
    let heard = heard(&stream(&[chunk])).await;
    let kinds: Vec<_> = heard.iter().map(kind).collect();
    assert_eq!(
        kinds,
        [
            "text_delta",
            "reasoning_delta",
            "reasoning_end",
            "usage",
            "tool_call",
            "completed"
        ]
    );
}

/// The text is for a program, which waits for all of it.
#[tokio::test]
async fn structured_text_comes_whole() {
    let mut program = Program::start().await;
    let request = json!({"output_schema": {"type": "object"}});
    let (_, heard) = program
        .converse(request, &[Answer::Whole(says("{}"))])
        .await;
    assert_eq!(heard, [completed(json!({"text": "{}"}))]);
}

#[tokio::test]
async fn an_answer_that_went_wrong_is_a_failure() {
    let call = |call: Value| stream(&[delta(json!({"tool_calls": [call]})), finish("tool_calls")]);
    let nameless = json!({"index": 3, "id": "c", "function": {"arguments": "{}"}});
    let without_id = json!({"index": 0, "function": {"name": "look"}});
    let without_index = json!({"id": "c", "function": {"name": "look"}});
    let too_long =
        json!({"error": {"code": 400, "message": "The context is too long"}, "choices": []});
    for (answer, message) in [
        // OpenAI.
        (
            stream(&[delta(json!({"refusal": "I can't."})), finish("stop")]),
            "provider refused the request: I can't.",
        ),
        (
            stream(&[too_long]),
            "provider stream error: The context is too long",
        ),
        (
            stream(&[finish("tired")]),
            "malformed streamed response: unknown finish_reason \"tired\"",
        ),
        (
            stream(&[]) + "data: {oops\n\n",
            "malformed streamed response: key must be a string at line 1 column 2",
        ),
        (call(nameless), "incomplete streamed tool call at index 3"),
        (call(without_id), "incomplete streamed tool call at index 0"),
        (
            call(without_index),
            "malformed streamed response: tool-call chunk is missing required index",
        ),
        // What answers can be no service at all.
        (
            http("200 OK", "<html>"),
            "malformed streamed response: expected streaming SSE response with \
            Content-Type text/event-stream, got \"application/json\": <html>",
        ),
    ] {
        let heard = heard(&answer).await;
        assert_eq!(
            heard,
            [json!({"kind": "failed", "model": "small", "message": message})]
        );
    }
}

#[tokio::test]
async fn a_list_of_models_that_never_comes_is_given_up() {
    let quick = json!({"short_request_timeout_ms": 200});
    let listed = models_of(quick, Answer::Stuck(String::new())).await;
    assert_eq!(listed["kind"], "models.failed");
}

async fn models(answer: String) -> Value {
    models_of(json!({}), Answer::Whole(answer)).await
}

async fn models_of(changes: Value, answer: Answer) -> Value {
    let mut program = Program::start_with(changes, &[]).await;
    program
        .say(json!({"kind": "models.list", "request_id": "7"}))
        .await;
    program.service.asked().await.answer(&answer).await;
    let mut listed = program.hear().await;
    assert_eq!(
        listed.as_object_mut().unwrap().remove("request_id"),
        Some("7".into())
    );
    listed
}

#[tokio::test]
async fn models_are_listed_with_what_the_service_says_of_them() {
    let list = json!({"object": "list", "data": [
        {"id": "ollama"},
        {"id": "vllm", "max_model_len": 1},
        {"id": "openrouter", "context_length": 2},
        {"id": "groq", "context_window": 3},
        {"id": "gateway", "max_input_tokens": 4, "reasoning_efforts": ["low", "high"], "default_reasoning_effort": "low"},
        {"object": "model"},
    ]});
    assert_eq!(
        models(http("200 OK", &list.to_string())).await,
        json!({
            "kind": "models.listed",
            "models": ["gateway", "groq", "ollama", "openrouter", "vllm"],
            "context_windows": {"vllm": 1, "openrouter": 2, "groq": 3, "gateway": 4},
            "model_capabilities": {"gateway": {"reasoning": {"levels": ["low", "high"], "default": "low"}}},
        })
    );
}

#[tokio::test]
async fn a_list_of_models_can_be_refused() {
    let long = "ж".repeat(150);
    for (answer, expected) in [
        (
            http("401 Unauthorized", "who?"),
            json!({"message": "HTTP 401: who?", "code": "unauthorized"}),
        ),
        (
            http("500 Oops", &long),
            json!({"message": format!("HTTP 500: {}…", "ж".repeat(100))}),
        ),
    ] {
        let mut expected = expected;
        expected["kind"] = "models.failed".into();
        assert_eq!(models(answer).await, expected);
    }
}
