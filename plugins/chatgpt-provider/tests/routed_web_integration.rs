//! The web tools, from the call the gate routed here to its one result.

mod support;

use serde_json::{json, Value};
use support::{Harness, Service};

fn call(id: &str, commands: Value) -> Value {
    json!({ "id": id, "model": "gpt-test", "commands": commands,
        "invocation": { "conversation_id": "conversation" } })
}

#[tokio::test]
async fn calls_run_side_by_side_and_a_cancelled_one_gets_one_result() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    let search = json!({ "search_query": [{ "q": "slow" }] });
    provider
        .send("web.request", call("slow", search.clone()))
        .await;
    let slow = service.request().await;
    assert!(slow.head.starts_with("POST /alpha/search"));
    assert_eq!(slow.body["commands"], search);
    provider
        .send("web.request", call("slow", search.clone()))
        .await;
    let twice = provider.next_of("web.result").await;
    assert_eq!(twice["error"], "web request `slow` is already in flight");

    let images = json!({ "image_query": [{ "q": "moon" }] });
    provider.send("web.request", call("images", images)).await;
    let request = service.request().await;
    assert_eq!(
        request.body["id"], slow.body["id"],
        "one conversation, one session"
    );
    // Results are opaque, and none is too large to pass on.
    let results = json!([{ "type": "image_result", "future": { "x": 1 },
        "large": "Z".repeat(60_000) }]);
    let found = json!({ "output": "exact", "encrypted_output": "sealed", "results": results });
    request.json(found).await;
    assert_eq!(
        provider.next_of("web.result").await,
        json!({ "id": "images", "output": { "text": "exact", "results": results },
            "provider_state": { "encrypted_output": "sealed" }, "kind": "chatgpt.web.result" })
    );

    for _ in 0..2 {
        provider.send("web.cancel", json!({ "id": "slow" })).await;
    }
    let cancelled = provider.next_of("web.result").await;
    assert_eq!(cancelled["id"], "slow");
    assert_eq!(cancelled["error"], "web request cancelled");
    slow.dropped().await;
    provider.send("web.request", call("slow", search)).await;
    let request = service.request().await;
    request
        .json(json!({ "encrypted_output": null, "output": "found" }))
        .await;
    let found = provider.next_of("web.result").await;
    assert_eq!(
        found["output"],
        json!({ "text": "found" }),
        "its ID is free again"
    );
}

/// The service answers a screenshot it could not make with what went wrong,
/// not with an error.
#[tokio::test]
async fn a_failed_screenshot_is_an_error_that_keeps_what_the_service_said() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    let made = include_str!("fixtures/web/screenshot-reference-success.json");
    let failed = include_str!("fixtures/web/screenshot-direct-url-failure.json");
    for (answer, error) in [
        (made, Value::Null),
        (
            failed,
            json!("web screenshot failed: provider could not resolve the screenshot call"),
        ),
    ] {
        let commands = json!({ "screenshot": [{ "ref_id": "turn10view0", "pageno": 0 }] });
        provider.send("web.request", call("shot", commands)).await;
        let answer: Value = serde_json::from_str(answer).unwrap();
        service.request().await.json(answer.clone()).await;
        let result = provider.next_of("web.result").await;
        assert_eq!(result["error"], error);
        assert_eq!(result["output"]["text"], answer["output"]);
        assert_eq!(result["output"]["results"], answer["results"]);
        assert_eq!(
            result["provider_state"]["encrypted_output"],
            answer["encrypted_output"]
        );
    }
}

#[tokio::test]
async fn a_call_that_cannot_be_read_asks_nothing_of_the_service() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    let search = json!({ "search_query": [{ "q": "x" }] });
    for (field, wrong, expected) in [
        (
            "commands",
            json!({ "weather": [{}] }),
            "unsupported web request command family",
        ),
        (
            "commands",
            json!({ "open": [{ "ref_id": "" }] }),
            "`ref_id` must be non-empty",
        ),
        ("model", json!(""), "missing an acknowledged model"),
        ("invocation", json!({}), "names no conversation"),
    ] {
        let mut wrong_call = call("bad", search.clone());
        wrong_call[field] = wrong;
        provider.send("web.request", wrong_call).await;
        let result = provider.next_of("web.result").await;
        let error = result["error"].as_str().unwrap();
        assert!(error.contains(expected), "{error}");
    }
    service.hears_nothing().await;
}
