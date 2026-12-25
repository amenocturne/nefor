//! What a service is asked.

use serde_json::{json, Value};

use crate::program::{http, kind, says, Answer, Program};

/// The whole request, because every byte is for some service.
#[tokio::test]
async fn a_request_with_everything() {
    let mut program = Program::start().await;
    program
        .say(json!({"kind": "key.set", "key": "sesame"}))
        .await;
    let tool = json!({"name": "look", "description": "Looks.", "parameters": {"type": "object"}});
    let request = json!({
        "messages": [
            {"role": "system", "content": "Be kind."},
            {"role": "user", "content": "Look."},
            {"role": "assistant", "content": "I do.", "tool_calls": [
                {"id": "c1", "type": "function", "function": {"name": "look", "arguments": "{\"at\": 1}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "a tree"},
        ],
        "tools": [tool], "reasoning_effort": "high", "output_schema": {"type": "object"},
        "request_additions": {"usage": {"include": true}, "seed": 1},
    });
    let (asked, _) = program
        .converse(request, &[Answer::Whole(says("{}"))])
        .await;
    let host = program.service.address().replace("http://", "");
    let body = concat!(
        r#"{"model":"small","messages":["#,
        r#"{"role":"system","content":"Be kind."},"#,
        r#"{"role":"user","content":"Look."},"#,
        r#"{"role":"assistant","content":"I do.","tool_calls":[{"id":"c1","type":"function","#,
        r#""function":{"name":"look","arguments":"{\"at\": 1}"}}]},"#,
        r#"{"role":"tool","content":"a tree","tool_call_id":"c1"}],"#,
        r#""stream":true,"reasoning_effort":"high","stream_options":{"include_usage":true},"#,
        r#""tools":[{"type":"function","function":{"name":"look","description":"Looks.","parameters":{"type":"object"}}}],"#,
        r#""response_format":{"type":"json_schema","json_schema":{"name":"mag_output","strict":true,"schema":{"type":"object"}}},"#,
        r#""usage":{"include":true},"seed":1}"#,
    );
    assert_eq!(asked[0].body, body);
    let head = [
        "POST /v1/chat/completions HTTP/1.1".into(),
        "accept: text/event-stream".into(),
        "accept-encoding: identity".into(),
        "content-type: application/json".into(),
        "authorization: Bearer sesame".into(),
        format!("host: {host}"),
        format!("content-length: {}", body.len()),
    ];
    assert_eq!(asked[0].head.lines().collect::<Vec<_>>(), head);
}

#[tokio::test]
async fn a_key_goes_where_the_service_wants_it() {
    for (more, key, expected) in [
        (&[][..], "", None),
        (
            &["--auth-header", "Its-Header"][..],
            "sesame",
            Some("its-header: sesame"),
        ),
        (
            &["--auth-header", "authorization"][..],
            "sesame",
            Some("authorization: Bearer sesame"),
        ),
    ] {
        let mut program = Program::start_with(json!({}), more).await;
        program.say(json!({"kind": "key.set", "key": key})).await;
        program
            .say(json!({"kind": "models.list", "request_id": "1"}))
            .await;
        let mut asked = program.service.asked().await;
        asked.answer(&Answer::Whole(http("200 OK", "{}"))).await;
        let head: Vec<_> = asked.head.lines().collect();
        let start = ["GET /v1/models HTTP/1.1"].into_iter().chain(expected);
        assert_eq!(
            head[..head.len() - 1],
            start.chain(["accept: */*"]).collect::<Vec<_>>(),
            "{head:?}"
        );
    }
}

#[tokio::test]
async fn the_content_of_a_message_is_text_or_nothing() {
    let mut program = Program::start().await;
    let calls =
        json!([{"id": "c", "type": "function", "function": {"name": "look", "arguments": "{}"}}]);
    let image = json!({"type": "media", "data": "AAAA"});
    let messages = json!([
        {"role": "assistant", "tool_calls": calls},
        {"role": "assistant", "content": " ", "tool_calls": calls},
        {"role": "tool", "tool_call_id": "c", "content": ""},
        {"role": "tool", "tool_call_id": "c", "content": image},
    ]);
    let (asked, _) = program
        .converse(
            json!({"messages": messages, "tools": []}),
            &[Answer::Whole(says("x"))],
        )
        .await;
    let sent = asked[0].json();
    // Ollama refuses the content `null` beside tool calls.
    assert_eq!(
        sent["messages"][0],
        json!({"role": "assistant", "tool_calls": calls})
    );
    assert_eq!(sent["messages"][1], sent["messages"][0]);
    assert_eq!(sent["messages"][2]["content"], "");
    assert_eq!(sent["messages"][3]["content"], image.to_string());
    assert!(sent.get("tools").is_none());
}

#[tokio::test]
async fn reasoning_goes_back_only_where_it_came_from() {
    let mut program = Program::start().await;
    let context = |changes: Value, artifact: Value| {
        let mut context = json!({"provider": "lab", "base_url": program.service.address(), "model": "small",
            "format": "openai-chat-reasoning-v1", "artifact": artifact});
        context
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
        json!({"role": "assistant", "content": "x", "provider_context": context})
    };
    let thought = json!({"reasoning": "hm"});
    let messages = json!([
        context(json!({}), thought.clone()),
        context(
            json!({}),
            json!({"reasoning_details": [{"type": "reasoning.text", "signature": "s"}]})
        ),
        context(json!({"provider": "other"}), thought.clone()),
        context(json!({"base_url": "http://elsewhere"}), thought.clone()),
        context(json!({"model": "large"}), thought.clone()),
        context(json!({"format": "another"}), thought.clone()),
    ]);
    let (asked, _) = program
        .converse(json!({"messages": messages}), &[Answer::Whole(says("x"))])
        .await;
    let sent = asked[0].json();
    let plain = json!({"role": "assistant", "content": "x"});
    assert_eq!(
        sent["messages"][0],
        json!({"role": "assistant", "content": "x", "reasoning": "hm"})
    );
    assert_eq!(
        sent["messages"][1]["reasoning_details"][0]["signature"],
        "s"
    );
    assert_eq!(
        sent["messages"].as_array().unwrap()[2..],
        [plain.clone(), plain.clone(), plain.clone(), plain]
    );
}

#[tokio::test]
async fn a_request_that_makes_no_sense_is_not_sent() {
    for (request, problem) in [
        (json!({"model": null}), "no model configured"),
        (json!({"messages": "hi"}), "expected a sequence"),
        (json!({"request_additions": {"stream": false}}), "`stream`"),
    ] {
        let mut program = Program::start().await;
        let (_, heard) = program.converse(request, &[]).await;
        assert_eq!(kind(&heard[0]), "failed");
        assert!(
            heard[0]["message"].as_str().unwrap().contains(problem),
            "{heard:?}"
        );
    }
}

/// It isn't asked again in another way: whoever chose the model has to know.
#[tokio::test]
async fn what_the_model_cannot_do_fails_with_a_code() {
    let mut program = Program::start().await;
    for (says, code) in [
        ("does not support tools", "tools_unsupported"),
        ("does not support thinking", "thinking_unsupported"),
    ] {
        let error = json!({"error": {"message": format!("\"small\" {says}")}});
        let refusal = Answer::Whole(http("400 Bad Request", &error.to_string()));
        let request = json!({"tools": [{"name": "look"}], "reasoning_effort": "high"});
        let (_, heard) = program.converse(request, &[refusal]).await;
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert_eq!(kind(&heard[0]), "failed");
        assert_eq!(heard[0]["code"], code);
        assert!(heard[0]["message"].as_str().unwrap().contains(says));
    }
}

#[tokio::test]
async fn the_effort_none_says_nothing_about_thinking() {
    let mut program = Program::start().await;
    for (effort, sent) in [("none", None), ("low", Some("low"))] {
        let request = json!({"reasoning_effort": effort});
        let (asked, _) = program.converse(request, &[Answer::Whole(says("x"))]).await;
        let body = asked[0].json();
        let field = body
            .get("reasoning_effort")
            .map(|effort| effort.as_str().unwrap());
        assert_eq!(field, sent);
    }
}
