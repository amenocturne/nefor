//! Requests to the service as the provider's owner sees them: what streams,
//! what is retried, and what a cancel, a logout or a lost pipe stops.

mod support;

use std::time::Duration;

use chatgpt_provider::auth::store::{
    load, save, AccessToken, AuthDotJson, ChatgptAccountId, RefreshToken, TokenData,
};
use chatgpt_provider::auth::AuthStore;
use chatgpt_provider::responses::StreamLimits;
use chatgpt_provider::transport::TransportError;
use serde_json::{json, Value};
use support::{answer, complete, made, said, soon, sse, Harness, Service};

fn names(events: &[Value]) -> Vec<&str> {
    events
        .iter()
        .map(|event| event["event"].as_str().unwrap())
        .collect()
}

fn impatient(headers_ms: u64) -> StreamLimits {
    StreamLimits {
        response_headers: Duration::from_millis(headers_ms),
        ..Default::default()
    }
}

#[tokio::test]
async fn an_answer_streams_and_ends_with_everything_it_said() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    let tool = json!({ "name": "read.file", "parameters": { "type": "object" } });
    provider
        .send("tool.register", json!({ "tools": [tool] }))
        .await;
    provider.ask("a", json!({ "tools": ["read.file"] })).await;
    let request = service.request().await;
    assert_eq!(request.header("authorization"), Some("Bearer token"));
    let name = request.body["tools"][0]["name"].clone();
    assert_ne!(name, "read.file", "the service takes no dots");
    let call = json!({ "type": "function_call", "id": "fc", "call_id": "call", "name": name,
        "arguments": "{\"path\":\"x\"}" });
    let usage = json!({ "input_tokens": 5, "output_tokens": 2, "total_tokens": 7 });
    request
        .stream(&[
            json!({ "type": "response.reasoning_summary_text.delta", "delta": "**Look" }),
            json!({ "type": "response.reasoning_text.delta", "delta": "closer" }),
            said("I'll "),
            said("look."),
            made(1, call),
            made(
                0,
                json!({ "type": "reasoning", "encrypted_content": "sealed", "summary": [] }),
            ),
            json!({ "type": "response.completed", "response": { "id": "r", "usage": usage } }),
        ])
        .await;
    let events = provider.events("a").await;
    assert_eq!(
        names(&events),
        [
            "usage",
            "reasoning_delta",
            "reasoning_delta",
            "text_delta",
            "text_delta",
            "usage",
            "response_completed",
            "usage",
            "tool_call",
            "completed",
        ]
    );
    assert_eq!(events[0]["context_input_accuracy"], "estimated");
    assert_eq!(events[5]["latest_response_usage"]["total_tokens"], 7);
    assert_eq!(events[7]["input_tokens"], 5);
    assert_eq!(events[8]["id"], "call");
    assert_eq!(events[8]["name"], "read.file");
    assert_eq!(events[8]["arguments"], json!({ "path": "x" }));
    let last = &events[9];
    assert_eq!(last["text"], "I'll look.");
    assert_eq!(last["reasoning"], "1. Look\ncloser");
    assert_eq!(last["finish_reason"], "tool_calls");
    let items = &last["provider_context"]["artifact"]["items"];
    assert_eq!(
        items[0]["type"], "reasoning",
        "in the order of the response"
    );
    assert_eq!(items[1]["type"], "function_call");
    provider.end().await.unwrap();
}

/// What the model returned goes back as it was, before the tool's result. The
/// service refuses the ID of a search it made itself.
#[tokio::test]
async fn returned_items_go_back_in_the_next_request() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    let tools = json!([{ "name": "inspect" }]);
    provider
        .send("tool.register", json!({ "tools": tools }))
        .await;
    provider.ask("first", json!({ "tools": ["inspect"] })).await;
    let sealed = json!({ "type": "reasoning", "id": "rs", "encrypted_content": "sealed",
        "summary": [] });
    let search = json!({ "type": "web_search_call", "id": "ws", "status": "completed",
        "action": { "type": "search", "query": "rust" } });
    let call = json!({ "type": "function_call", "id": "fc", "name": "inspect", "arguments": "{}",
        "call_id": "call" });
    let items = [
        made(0, sealed.clone()),
        made(1, search),
        made(2, call.clone()),
        complete(),
    ];
    service.request().await.stream(&items).await;
    let context = provider.last_event("first").await["provider_context"].clone();
    assert_eq!(context["artifact"]["items"][1]["id"], "ws");

    let messages = json!([
        { "role": "user", "content": "hi" },
        { "role": "assistant", "content": "", "provider_context": context },
        { "role": "tool", "tool_call_id": "call", "content": "details" },
    ]);
    let second = json!({ "tools": ["inspect"], "messages": messages });
    provider.ask("second", second).await;
    let request = service.request().await;
    assert_eq!(
        request.body["input"].as_array().unwrap()[1..],
        [
            sealed,
            json!({ "type": "web_search_call", "status": "completed",
                "action": { "type": "search", "query": "rust" } }),
            call,
            json!({ "type": "function_call_output", "call_id": "call", "output": "details" }),
        ]
    );
    request.stream(&answer("done")).await;
    assert_eq!(provider.last_event("second").await["text"], "done");
}

#[tokio::test]
async fn requests_side_by_side_keep_their_own_tools_and_options() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    let tools = json!([{ "name": "alpha" }, { "name": "beta" }]);
    provider
        .send("tool.register", json!({ "tools": tools }))
        .await;
    let fast = json!({ "tools": ["alpha"], "provider_options": { "service_tier": "fast" } });
    provider.ask("a", fast).await;
    let structured = json!({ "tools": ["beta"], "output_schema": { "type": "object" } });
    provider.ask("b", structured).await;
    let (one, two) = (service.request().await, service.request().await);
    let (a, b) = if one.body["tools"][0]["name"] == "alpha" {
        (one, two)
    } else {
        (two, one)
    };
    assert_eq!(a.body["tools"].as_array().unwrap().len(), 1);
    assert_eq!(a.body["service_tier"], "priority");
    assert!(a.body.get("text").is_none());
    assert_eq!(b.body["tools"][0]["name"], "beta");
    assert!(b.body.get("service_tier").is_none());
    let schema = &b.body["text"]["format"]["schema"];
    assert_eq!(schema, &json!({ "type": "object" }));
    b.stream(&answer("{}")).await;
    let events = provider.events("b").await;
    assert!(
        !names(&events).contains(&"text_delta"),
        "an object makes sense only as a whole"
    );
    a.stream(&answer("done")).await;
    assert_eq!(provider.last_event("a").await["text"], "done");
}

/// The service finds what it has cached of a conversation by these IDs.
#[tokio::test]
async fn the_requests_of_a_conversation_share_its_session_and_cache() {
    let service = Service::start().await;
    let provider = Harness::start(&service).await;
    let mut seen = Vec::new();
    for (id, conversation) in [("a", "one"), ("b", "one"), ("c", "two")] {
        let extra = json!({ "conversation_id": conversation });
        provider.ask(id, extra).await;
        let request = service.request().await;
        let thread = request.header("thread-id").unwrap().to_owned();
        assert_eq!(request.body["prompt_cache_key"], *thread);
        let session = request.header("session-id").unwrap().to_owned();
        assert_ne!(session, thread);
        seen.push((session, thread));
    }
    let mut body = compaction("d");
    body["conversation_id"] = "one".into();
    provider.send("compaction.request", body).await;
    let request = service.request().await;
    assert_eq!(request.header("session-id"), Some(&*seen[0].0));
    assert_eq!(request.body["prompt_cache_key"], *seen[0].1);
    assert_eq!(seen[0], seen[1]);
    assert_ne!(seen[0].0, seen[2].0);
    assert_ne!(seen[0].1, seen[2].1);
}

#[tokio::test]
async fn a_request_that_cannot_be_read_fails_once_and_asks_nothing() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    for (field, wrong) in [
        ("tools", json!(true)),
        ("provider_options", json!({ "service_tier": "slow" })),
        ("reasoning_effort", json!("huge")),
        ("messages", json!("hi")),
        ("messages", json!([{ "role": "narrator" }])),
        ("model", Value::Null),
    ] {
        provider.ask("a", json!({ field: wrong })).await;
        let events = provider.events("a").await;
        assert_eq!(names(&events), ["failed"], "{field}");
        assert!(events[0]["error"].is_string());
    }
    service.hears_nothing().await;
}

/// Whatever breaks before the response is complete is taken back, reported
/// and asked again.
#[tokio::test]
async fn a_broken_response_is_taken_back_and_asked_again() {
    let item = |kind: &str| {
        json!({ "type": "response.output_item.added", "output_index": 0, "item": { "type": kind,
            "id": "i", "summary": [], "call_id": "c", "name": "n", "arguments": "" } })
    };
    let delta = |kind: &str, text: &str| json!({ "type": kind, "delta": text, "item_id": "i" });
    let failed = |message: &str| json!({ "type": "response.failed", "response": { "error": { "message": message } } });
    let summary = "response.reasoning_summary_text.delta";
    let arguments = "response.function_call_arguments.delta";
    for (events, missing, kind, began) in [
        (vec![], 64, "body_read", false),
        (vec![], 0, "clean_eof", false),
        (vec![said("partial")], 64, "body_read", true),
        (vec![said("")], 0, "clean_eof", true),
        (vec![delta(summary, "**Consider")], 64, "body_read", true),
        (vec![item("reasoning")], 64, "body_read", true),
        (vec![item("function_call")], 64, "body_read", true),
        (vec![delta(arguments, "{")], 64, "body_read", true),
        (
            vec![failed("Our servers are overloaded")],
            0,
            "semantic",
            false,
        ),
        (
            vec![said("partial"), failed("try again later")],
            0,
            "semantic",
            true,
        ),
    ] {
        let case = format!("{events:?} {kind}");
        let service = Service::start().await;
        let mut provider = Harness::start(&service).await;
        provider.ask("a", json!({})).await;
        let request = service.request().await;
        request
            .answer_part("200 OK", "text/event-stream", &sse(&events), missing)
            .await;
        service.request().await.stream(&answer("again")).await;
        let events = provider.events("a").await;
        let named = |name: &str| events.iter().find(|event| event["event"] == name);
        assert_eq!(named("attempt_discarded").is_some(), began, "{case}");
        let decision = named("retry_decision").unwrap();
        assert_eq!(decision["retry"], true, "{case}");
        assert_eq!(decision["failure_kind"], kind, "{case}");
        assert_eq!(decision["attempt"], 1, "{case}");
        assert_eq!(named("completed").unwrap()["text"], "again", "{case}");
        let billed = events
            .iter()
            .find_map(|event| event.get("billing_components"));
        assert_eq!(billed.unwrap().as_array().unwrap().len(), 2, "{case}");
    }
}

#[tokio::test]
async fn a_request_the_service_does_not_take_is_reported_and_asked_again() {
    let service = Service::start().await;
    let mut provider = Harness::with_limits(&service, impatient(300)).await;
    provider.ask("a", json!({})).await;
    drop(service.request().await);
    let _silent = service.request().await;
    let mut busy = service.request().await;
    let head = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 9\r\nRetry-After: 1\r\n\r\n";
    tokio::io::AsyncWriteExt::write_all(&mut busy.stream, head.as_bytes())
        .await
        .unwrap();
    service.request().await.stream(&answer("at last")).await;
    let events = provider.events("a").await;
    let decisions: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "retry_decision")
        .collect();
    let errors: Vec<_> = decisions
        .iter()
        .map(|decision| decision["error"].as_str().unwrap())
        .collect();
    assert!(
        errors[0].starts_with("could not send Responses request: "),
        "{errors:?}"
    );
    assert_eq!(errors[1], "stream error: no response headers after 300ms");
    assert_eq!(
        errors[2],
        "HTTP 503 Service Unavailable: <response body timed out>"
    );
    assert_eq!(decisions[2]["status"], 503);
    assert_eq!(decisions[2]["delay_ms"], 1000);
    assert_eq!(events.last().unwrap()["text"], "at last");
}

#[tokio::test]
async fn a_failure_that_will_not_pass_ends_the_request() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    provider.ask("a", json!({})).await;
    let bad = json!({ "type": "response.failed",
        "response": { "error": { "message": "bad input" } } });
    service.request().await.stream(&[said("x"), bad]).await;
    let events = provider.events("a").await;
    assert_eq!(
        names(&events),
        ["usage", "text_delta", "retry_decision", "usage", "error"]
    );
    assert_eq!(events[2]["retry"], false);
    assert_eq!(events[4]["message"], "bad input");

    provider.ask("b", json!({})).await;
    let request = service.request().await;
    request.answer("403 Forbidden", "text/plain", "no").await;
    assert_eq!(provider.last_event("b").await["message"], "HTTP 403: no");
}

/// A failed response can cost something too, and the service says how much.
#[tokio::test]
async fn failed_responses_are_billed_with_what_they_used() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    provider.ask("a", json!({})).await;
    for (tokens, message) in [(100, "try again later"), (7, "bad input")] {
        let usage = json!({ "input_tokens": tokens, "output_tokens": 1 });
        let response = json!({ "error": { "message": message }, "usage": usage });
        let failed = json!({ "type": "response.failed", "response": response });
        service.request().await.stream(&[failed]).await;
    }
    let events = provider.events("a").await;
    assert_eq!(names(&events).last(), Some(&"error"));
    let billed = events
        .iter()
        .find(|event| event.get("billing_components").is_some())
        .unwrap();
    assert_eq!(billed["billing_components"][0]["input_tokens"], 100);
    assert_eq!(billed["billing_components"][1]["input_tokens"], 7);
    assert_eq!(billed["input_tokens"], 107);
    assert_eq!(billed["output_tokens"], 2);
}

#[tokio::test]
async fn nothing_after_a_complete_response_matters() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    provider.ask("a", json!({})).await;
    let request = service.request().await;
    request
        .answer_part("200 OK", "text/event-stream", &sse(&answer("done")), 64)
        .await;
    assert_eq!(
        names(&provider.events("a").await),
        [
            "usage",
            "text_delta",
            "response_completed",
            "usage",
            "completed"
        ]
    );
}

#[tokio::test]
async fn a_model_that_refuses_reasoning_is_asked_without_it() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    provider
        .ask("a", json!({ "reasoning_effort": "high" }))
        .await;
    let request = service.request().await;
    assert_eq!(
        request.body["reasoning"],
        json!({ "effort": "high", "summary": "concise" })
    );
    let refusal = r#"{"error":{"message":"Unsupported parameter: 'reasoning.summary'"}}"#;
    request
        .answer("400 Bad Request", "application/json", refusal)
        .await;
    let request = service.request().await;
    assert!(request.body.get("reasoning").is_none());
    assert_eq!(request.body["include"], json!([]));
    request.stream(&answer("done")).await;
    let events = provider.events("a").await;
    let billed = events
        .iter()
        .find_map(|event| event.get("billing_components"));
    let billed = billed.unwrap().as_array().unwrap();
    assert_eq!(
        billed.len(),
        2,
        "the refused request may have cost something"
    );

    provider.ask("b", json!({})).await;
    let request = service.request().await;
    let asked = request.body.get("reasoning");
    assert!(asked.is_none(), "it is known from now on");
}

#[tokio::test]
async fn a_compaction_too_is_asked_again_without_reasoning() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    provider.send("compaction.request", compaction("c")).await;
    let refusal = r#"{"error":{"message":"Unsupported parameter: 'reasoning.summary'"}}"#;
    let request = service.request().await;
    assert!(request.body["reasoning"].is_object());
    request
        .answer("400 Bad Request", "application/json", refusal)
        .await;
    let request = service.request().await;
    assert!(request.body.get("reasoning").is_none());
    let sealed = json!({ "type": "compaction", "encrypted_content": "sealed" });
    request.stream(&[made(0, sealed.clone()), complete()]).await;
    let result = provider.next_of("compaction.result").await;
    assert_eq!(result["model_context_artifact"]["items"], json!([sealed]));
}

/// Whatever the model is called, and whether or not the model list arrived.
#[tokio::test]
async fn every_model_is_asked_to_reason_with_the_chosen_effort() {
    let service = Service::start().await;
    let provider = Harness::start(&service).await;
    for (model, effort) in [("gpt-6-sol", "high"), ("unheard-of", "none")] {
        let extra = json!({ "model": model, "reasoning_effort": effort });
        provider.ask(model, extra).await;
        let request = service.request().await;
        assert_eq!(
            request.body["reasoning"],
            json!({ "effort": effort, "summary": "concise" })
        );
        let sealed = json!(["reasoning.encrypted_content"]);
        assert_eq!(request.body["include"], sealed);
    }
    provider.ask("no effort", json!({})).await;
    let request = service.request().await;
    assert_eq!(request.body["reasoning"], json!({ "summary": "concise" }));
}

#[tokio::test]
async fn a_model_calls_one_tool_at_a_time_when_the_list_says_so() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    provider.send("models.list_requested", json!({})).await;
    let models =
        json!({ "models": [{ "slug": "gpt-5.5", "supports_parallel_tool_calls": false }] });
    service.request().await.json(models).await;
    provider.next_of("models.listed").await;
    for (model, parallel) in [("gpt-5.5", false), ("other", true)] {
        provider.ask(model, json!({ "model": model })).await;
        let request = service.request().await;
        assert_eq!(request.body["parallel_tool_calls"], parallel, "{model}");
    }
}

#[tokio::test]
async fn a_cancelled_request_dropped_and_its_id_is_free_again() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    provider.ask("a", json!({})).await;
    let mut streaming = service.request().await;
    streaming.begin().await;
    provider.ask("a", json!({})).await;
    let refused = provider.last_event("a").await;
    assert_eq!(
        refused["error"],
        "completion request `a` is already in flight"
    );
    let cancel = |id: &str| json!({ "request_id": id });
    provider.send("completion.cancel", cancel("nobody")).await;
    provider.send("completion.cancel", cancel("a")).await;
    streaming.dropped().await;

    // One that waits for its next attempt is cancelled just the same.
    provider.ask("a", json!({})).await;
    let busy = "503 Service Unavailable\r\nRetry-After: 30";
    service.request().await.answer(busy, "text/plain", "").await;
    while provider.next().await["event"] != "retry_decision" {}
    provider.send("completion.cancel", cancel("a")).await;
    provider.ask("a", json!({})).await;
    // So does one that has its answer.
    for text in ["new", "newer"] {
        service.request().await.stream(&answer(text)).await;
        assert_eq!(provider.last_event("a").await["text"], text);
        provider.ask("a", json!({})).await;
    }
}

fn compaction(id: &str) -> Value {
    json!({ "request_id": id, "conversation_id": "conversation", "model": "gpt-5.5",
        "messages": [{ "role": "user", "content": "remember" }] })
}

#[tokio::test]
async fn a_compaction_sends_the_earlier_checkpoint_and_the_rest_and_returns_a_new_one() {
    let service = Service::start().await;
    let mut provider = Harness::with_limits(&service, impatient(200)).await;
    let mut body = compaction("c");
    let earlier = json!({ "type": "compaction", "encrypted_content": "prior" });
    body["model_context_artifact"] = json!({ "items": [earlier] });
    body["provider_options"] = json!({ "service_tier": "fast" });
    provider.send("compaction.request", body).await;
    let _silent = service.request().await;
    let retry = provider.next_of("compaction.retry").await;
    assert_eq!(retry["request_id"], "c");
    assert_eq!(retry["attempt"], 1);
    assert_eq!(retry["message"], "no response headers after 200ms");
    let request = service.request().await;
    assert_eq!(request.body["service_tier"], "priority");
    assert_eq!(request.body["reasoning"], json!({ "summary": "concise" }));
    assert_eq!(request.body["include"], json!([]));
    assert_eq!(
        request.body["input"],
        json!([
            earlier,
            { "type": "message", "role": "user",
                "content": [{ "type": "input_text", "text": "remember" }] },
            { "type": "compaction_trigger" },
        ])
    );
    let sealed = json!({ "type": "compaction", "encrypted_content": "sealed" });
    request.stream(&[made(0, sealed.clone()), complete()]).await;
    let result = provider.next_of("compaction.result").await;
    assert_eq!(result["request_id"], "c");
    assert_eq!(result["model"], "gpt-5.5");
    assert_eq!(result["model_context_artifact"]["items"], json!([sealed]));

    // The same ID again, now in a conversation with a tool the service knows
    // by another name.
    let tools = json!([{ "name": "read.file" }]);
    provider
        .send("tool.register", json!({ "tools": tools }))
        .await;
    let mut body = compaction("c");
    let function = json!({ "name": "read.file", "arguments": "{}" });
    body["messages"] = json!([
        { "role": "assistant", "tool_calls": [{ "id": "call", "function": function }] },
        { "role": "tool", "tool_call_id": "call", "content": "text" },
    ]);
    provider.send("compaction.request", body).await;
    let request = service.request().await;
    let name = &request.body["tools"][0]["name"];
    assert_ne!(name, "read.file");
    assert_eq!(&request.body["input"][0]["name"], name);
}

/// A cancel needs no answer. After a logout the owner still waits for one.
#[tokio::test]
async fn a_compaction_ends_at_a_cancel_and_at_a_logout() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    provider
        .send("compaction.request", compaction("same"))
        .await;
    let mut compacting = service.request().await;
    compacting.begin().await;
    provider.ask("same", json!({})).await;
    let answering = service.request().await;
    let cancel = json!({ "request_id": "same" });
    provider.send("compaction.cancel", cancel).await;
    compacting.dropped().await;
    answering.stream(&answer("still here")).await;
    assert_eq!(provider.last_event("same").await["text"], "still here");

    provider.send("compaction.request", compaction("c")).await;
    let compacting = service.request().await;
    provider.send("logout_requested", json!({})).await;
    let result = provider.next_of("compaction.result").await;
    assert_eq!(result["request_id"], "c");
    assert_eq!(result["error"]["code"], "compaction_interrupted");
    compacting.dropped().await;
    let status = provider.next_of("auth.status").await;
    assert_eq!(status["state"], "login_required");
    assert!(status.get("source").is_none());
}

/// Credentials from a login. `age` is how long ago they were refreshed: after
/// eight days they need it again.
async fn login(folder: &std::path::Path, service: &Service, age: chrono::Duration) -> AuthStore {
    let path = folder.join("auth.json");
    let tokens = TokenData {
        id_token: "h.e30.s".into(),
        access_token: AccessToken("stale".into()),
        refresh_token: RefreshToken("refresh".into()),
        account_id: Some(ChatgptAccountId("account".into())),
    };
    let last_refresh = chrono::Utc::now() - age;
    let login = AuthDotJson {
        tokens,
        last_refresh,
    };
    save(&path, &login).unwrap();
    let url = format!("{}/token", service.url());
    AuthStore::load_from_disk_with_refresh_url(&path, url)
        .await
        .unwrap()
}

fn fresh() -> Value {
    json!({ "id_token": "h.e30.s", "access_token": "fresh", "refresh_token": "rotated" })
}

#[tokio::test]
async fn refused_credentials_are_refreshed_once_before_the_person_has_to_log_in() {
    let service = Service::start().await;
    let folder = tempfile::tempdir().unwrap();
    let auth = login(folder.path(), &service, chrono::Duration::zero()).await;
    let mut provider = Harness::with_auth(&service, auth, StreamLimits::default());
    for (id, token, accepted) in [("a", "Bearer stale", true), ("b", "Bearer fresh", false)] {
        provider.ask(id, json!({})).await;
        let request = service.request().await;
        assert_eq!(request.header("authorization"), Some(token));
        request
            .answer("401 Unauthorized", "text/plain", "old")
            .await;
        let refresh = service.request().await;
        assert!(refresh.head.starts_with("POST /token"), "{}", refresh.head);
        refresh.json(fresh()).await;
        let request = service.request().await;
        assert_eq!(request.header("authorization"), Some("Bearer fresh"));
        if accepted {
            request.stream(&answer("done")).await;
            assert_eq!(provider.last_event(id).await["text"], "done");
        } else {
            request
                .answer("401 Unauthorized", "text/plain", "old")
                .await;
            let status = provider.next_of("auth.status").await;
            assert_eq!(status["state"], "error");
            assert_eq!(
                status["message"],
                "auth failed (HTTP 401) — re-login via chatgpt-provider login"
            );
            assert_eq!(provider.last_event(id).await["message"], "HTTP 401: old");
        }
    }
}

/// Another process may have logged in again: its credentials come first. After
/// the service has taken the credentials once, everything can be tried again.
#[tokio::test]
async fn each_way_to_recover_credentials_is_tried_once() {
    let service = Service::start().await;
    let folder = tempfile::tempdir().unwrap();
    let auth = login(folder.path(), &service, chrono::Duration::zero()).await;
    let mut provider = Harness::with_auth(&service, auth, StreamLimits::default());
    let path = folder.path().join("auth.json");
    let mut other = load(&path).unwrap().unwrap();
    other.tokens.access_token = AccessToken("other".into());
    save(&path, &other).unwrap();

    provider.ask("a", json!({})).await;
    for token in ["Bearer stale", "Bearer other", "Bearer fresh"] {
        if token == "Bearer fresh" {
            service.request().await.json(fresh()).await;
        }
        let request = service.request().await;
        assert_eq!(request.header("authorization"), Some(token));
        if token == "Bearer fresh" {
            let broken = sse(&[]);
            request
                .answer_part("200 OK", "text/event-stream", &broken, 64)
                .await;
        } else {
            request
                .answer("401 Unauthorized", "text/plain", "old")
                .await;
        }
    }
    let request = service.request().await;
    request
        .answer("401 Unauthorized", "text/plain", "old")
        .await;
    let mut newest = fresh();
    newest["access_token"] = "newest".into();
    service.request().await.json(newest).await;
    let request = service.request().await;
    assert_eq!(request.header("authorization"), Some("Bearer newest"));
    request.stream(&answer("done")).await;
    assert_eq!(provider.last_event("a").await["text"], "done");
}

#[tokio::test]
async fn a_login_that_cannot_be_refreshed_is_over() {
    let service = Service::start().await;
    let folder = tempfile::tempdir().unwrap();
    let auth = login(folder.path(), &service, chrono::Duration::days(9)).await;
    let mut provider = Harness::with_auth(&service, auth, StreamLimits::default());
    provider.ask("a", json!({})).await;
    let refresh = service.request().await;
    refresh
        .answer("400 Bad Request", "text/plain", "invalid_grant")
        .await;
    let status = provider.next_of("auth.status").await;
    assert_eq!(status["state"], "error");
    let message = status["message"].as_str().unwrap();
    assert!(message.starts_with("refresh: "), "{message}");
    let failed = provider.last_event("a").await;
    let message = failed["message"].as_str().unwrap();
    assert!(message.starts_with("token refresh failed: "), "{message}");
    provider.ask("b", json!({})).await;
    let failed = provider.last_event("b").await;
    assert_eq!(
        failed["message"],
        "auth not connected; cannot complete turn"
    );
}

/// The service may be down for a while. The login is as good as before.
#[tokio::test]
async fn a_refresh_that_fails_for_now_is_no_logout() {
    let service = Service::start().await;
    let folder = tempfile::tempdir().unwrap();
    let auth = login(folder.path(), &service, chrono::Duration::days(9)).await;
    let mut provider = Harness::with_auth(&service, auth, StreamLimits::default());
    provider.ask("a", json!({})).await;
    let refresh = service.request().await;
    refresh
        .answer("400 Bad Request", "text/plain", "something odd")
        .await;
    let status = provider.next_of("auth.status").await;
    assert_eq!(status["state"], "connected");
    let failed = provider.last_event("a").await;
    let message = failed["message"].as_str().unwrap();
    assert!(message.contains("temporarily unavailable"), "{message}");

    provider.ask("b", json!({})).await;
    service.request().await.json(fresh()).await;
    let request = service.request().await;
    assert_eq!(request.header("authorization"), Some("Bearer fresh"));
}

#[tokio::test]
async fn the_models_and_the_plan_are_asked_for_with_refreshed_credentials() {
    for asked in ["models.list_requested", "usage.requested"] {
        let service = Service::start().await;
        let folder = tempfile::tempdir().unwrap();
        let auth = login(folder.path(), &service, chrono::Duration::days(9)).await;
        let provider = Harness::with_auth(&service, auth, StreamLimits::default());
        provider.send(asked, json!({})).await;
        let refresh = service.request().await;
        assert!(refresh.head.starts_with("POST /token"), "{}", refresh.head);
        refresh.json(fresh()).await;
        let request = service.request().await;
        assert!(request.head.starts_with("GET "), "{}", request.head);
        assert_eq!(request.header("authorization"), Some("Bearer fresh"));
    }
}

/// The refresh token is used up once the service has answered, so losing that
/// answer would end the login.
#[tokio::test]
async fn a_refresh_is_saved_even_when_its_request_is_cancelled() {
    let service = Service::start().await;
    let folder = tempfile::tempdir().unwrap();
    let auth = login(folder.path(), &service, chrono::Duration::days(9)).await;
    let mut provider = Harness::with_auth(&service, auth, StreamLimits::default());
    provider.ask("a", json!({})).await;
    let refresh = service.request().await;
    let cancel = json!({ "request_id": "a" });
    provider.send("completion.cancel", cancel).await;
    // Refused, which shows that the cancel before it has been read.
    provider.ask("b", json!({ "tools": true })).await;
    assert_eq!(provider.last_event("b").await["event"], "failed");
    refresh.json(fresh()).await;
    provider.ask("c", json!({})).await;
    let request = service.request().await;
    assert_eq!(request.header("authorization"), Some("Bearer fresh"));
    let saved = load(&folder.path().join("auth.json")).unwrap().unwrap();
    assert_eq!(saved.tokens.refresh_token, RefreshToken("rotated".into()));
}

/// Quitting or switching the session closes the input at any moment.
#[tokio::test]
async fn a_refresh_is_saved_even_when_the_process_stops() {
    let service = Service::start().await;
    let folder = tempfile::tempdir().unwrap();
    let auth = login(folder.path(), &service, chrono::Duration::days(9)).await;
    let provider = Harness::with_auth(&service, auth, StreamLimits::default());
    provider.ask("a", json!({})).await;
    let refresh = service.request().await;
    let ending = tokio::spawn(provider.end());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!ending.is_finished(), "the answer is still to come");
    refresh.json(fresh()).await;
    ending.await.unwrap().unwrap();
    let saved = load(&folder.path().join("auth.json")).unwrap().unwrap();
    assert_eq!(saved.tokens.refresh_token, RefreshToken("rotated".into()));
}

#[tokio::test]
async fn a_failed_refresh_is_not_tried_again_when_the_process_stops() {
    for stops_during_the_attempt in [true, false] {
        let service = Service::start().await;
        let folder = tempfile::tempdir().unwrap();
        let auth = login(folder.path(), &service, chrono::Duration::days(9)).await;
        let provider = Harness::with_auth(&service, auth, StreamLimits::default());
        provider.ask("a", json!({})).await;
        let refresh = service.request().await;
        let busy = "503 Service Unavailable\r\nRetry-After: 8";
        if stops_during_the_attempt {
            let ending = tokio::spawn(provider.end());
            tokio::time::sleep(Duration::from_millis(50)).await;
            refresh.answer(busy, "text/plain", "").await;
            soon("the end", ending).await.unwrap().unwrap();
        } else {
            refresh.answer(busy, "text/plain", "").await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            provider.end().await.unwrap();
        }
        service.hears_nothing().await;
    }
}

#[tokio::test]
async fn someone_who_asks_for_the_models_or_the_plan_hears_of_a_failure() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    provider.send("models.list_requested", json!({})).await;
    let models = json!({ "models": [{ "slug": "new-model", "context_window": 5 }] });
    service.request().await.json(models).await;
    let listed = provider.next_of("models.listed").await;
    assert_eq!(listed["context_windows"], json!({ "new-model": 5 }));
    provider.send("usage.requested", json!({})).await;
    let plan = json!({ "plan_type": "pro" });
    service.request().await.json(plan).await;
    assert_eq!(provider.next_of("usage.updated").await["plan_type"], "pro");

    for (asked, failed) in [
        ("models.list_requested", "models.list_failed"),
        ("usage.requested", "usage.error"),
    ] {
        provider.send(asked, json!({})).await;
        let request = service.request().await;
        request.answer("403 Forbidden", "text/plain", "no").await;
        let failed = provider.next_of(failed).await;
        assert_eq!(failed["message"], "responses endpoint returned 403: no");
    }

    // Only a model whose context window is known can be selected.
    for (model, kind) in [("new-model", "model.set_ack"), ("unheard-of", "turn.error")] {
        provider.send("model.set", json!({ "model": model })).await;
        assert_eq!(provider.next().await["kind"], format!("chatgpt.{kind}"));
    }

    provider.ask("a", json!({ "model": Value::Null })).await;
    let request = service.request().await;
    assert_eq!(request.body["model"], "new-model");
}

#[tokio::test]
async fn a_lost_pipe_or_a_closed_input_drops_what_still_runs() {
    for lost in ["output", "broken input", "closed input"] {
        let service = Service::start().await;
        let provider = Harness::start(&service).await;
        provider.ask("a", json!({})).await;
        let mut request = service.request().await;
        request.begin().await;
        match lost {
            "output" => {
                let result = provider.end_without_output().await;
                assert!(matches!(result, Err(TransportError::WriterClosed)));
            }
            "broken input" => {
                provider.fail_input().await;
                assert!(matches!(provider.end().await, Err(TransportError::Io(_))));
            }
            _ => provider.end().await.unwrap(),
        }
        request.dropped().await;
    }
}

#[tokio::test]
async fn a_slow_reader_gets_every_part_of_the_answer() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    provider.ask("a", json!({})).await;
    let mut events = vec![said("x"); 400];
    events.push(complete());
    service.request().await.stream(&events).await;
    soon("the output to fill up", async {
        while provider.lines.len() < 256 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    let events = provider.events("a").await;
    let deltas = names(&events)
        .into_iter()
        .filter(|name| *name == "text_delta");
    assert_eq!(deltas.count(), 400);
    assert_eq!(events.last().unwrap()["text"], "x".repeat(400));
}

/// The real process, whose standard input stays open: it has to end by itself
/// once nobody reads its output.
#[tokio::test]
async fn the_process_ends_when_its_output_is_lost() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let service = Service::start().await;
    let folder = tempfile::tempdir().unwrap();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_chatgpt-provider"))
        .args(["--base-url", &service.url()])
        .env("NEFOR_DATA_DIR", folder.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let first = soon("the ready line", output.next_line()).await.unwrap();
    assert_eq!(first.unwrap(), r#"{"ready":true}"#);
    let line = |body: Value| format!("{}\n", json!({ "from": "engine", "body": body }));
    let token = line(json!({ "kind": "chatgpt.auth.set", "token": "synthetic" }));
    input.write_all(token.as_bytes()).await.unwrap();
    // Signing in asks for the models and the plan.
    for _ in 0..2 {
        service.request().await.json(json!({ "models": [] })).await;
    }
    let mut running = Vec::new();
    for id in ["a", "b"] {
        let request = line(
            json!({ "kind": "chatgpt.completion.request", "request_id": id,
            "model": "m", "messages": [{ "role": "user", "content": "hi" }] }),
        );
        input.write_all(request.as_bytes()).await.unwrap();
        running.push(service.request().await);
    }
    drop(output);
    let unheard = running.remove(0);
    unheard.stream(&answer("nobody reads this")).await;
    running.remove(0).dropped().await;
    let status = soon("the process to end", child.wait()).await.unwrap();
    assert!(!status.success());
    drop(input);
}
