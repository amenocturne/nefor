//! Looking at the web and making images: one request, one answer.

mod support;

use serde_json::{json, Value};
use support::{Harness, Service};

fn look(commands: Value) -> Value {
    json!({ "model": "gpt-test", "commands": commands, "conversation": "conversation" })
}

#[tokio::test]
async fn requests_run_side_by_side_and_a_cancelled_one_says_so() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    let search = json!({ "search_query": [{ "q": "slow" }] });
    provider
        .request("slow", "web.request", look(search.clone()))
        .await;
    let slow = service.request().await;
    assert!(slow.head.starts_with("POST /alpha/search"));
    assert_eq!(slow.body["commands"], search);

    let images = json!({ "image_query": [{ "q": "moon" }] });
    provider
        .request("images", "web.request", look(images))
        .await;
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
        provider.last_event("images").await,
        json!({ "kind": "completed", "request_id": "images", "text": "exact",
            "results": results, "encrypted_output": "sealed" })
    );

    provider.cancel("slow").await;
    provider.cancel("slow").await;
    assert_eq!(provider.last_event("slow").await["kind"], "cancelled");
    slow.dropped().await;
    provider.request("slow", "web.request", look(search)).await;
    let request = service.request().await;
    request
        .json(json!({ "encrypted_output": null, "output": "found" }))
        .await;
    let found = provider.last_event("slow").await;
    assert_eq!(found["text"], "found", "its ID is free again");
}

#[tokio::test]
async fn requests_that_name_no_conversation_share_a_session_of_their_own() {
    let service = Service::start().await;
    let provider = Harness::start(&service).await;
    let other = Harness::start(&service).await;
    let mut look = look(json!({ "open": [{ "ref_id": "turn0search0" }] }));
    look.as_object_mut().unwrap().remove("conversation");
    let mut sessions = Vec::new();
    for (provider, id) in [(&provider, "a"), (&provider, "b"), (&other, "c")] {
        provider.request(id, "web.request", look.clone()).await;
        sessions.push(service.request().await.body["id"].clone());
    }
    assert_eq!(sessions[0], sessions[1]);
    assert_ne!(sessions[0], sessions[2]);
}

/// The service answers a screenshot it could not make with what went wrong,
/// not with an error.
#[tokio::test]
async fn a_failed_screenshot_keeps_what_the_service_said() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    let made = include_str!("fixtures/web/screenshot-reference-success.json");
    let failed = include_str!("fixtures/web/screenshot-direct-url-failure.json");
    for (answer, kind, message) in [
        (made, "completed", Value::Null),
        (
            failed,
            "failed",
            json!("web screenshot failed: provider could not resolve the screenshot call"),
        ),
    ] {
        let commands = json!({ "screenshot": [{ "ref_id": "turn10view0", "pageno": 0 }] });
        provider
            .request("shot", "web.request", look(commands))
            .await;
        let answer: Value = serde_json::from_str(answer).unwrap();
        service.request().await.json(answer.clone()).await;
        let result = provider.last_event("shot").await;
        assert_eq!(result["kind"], kind);
        assert_eq!(result["message"], message);
        assert_eq!(result["text"], answer["output"]);
        assert_eq!(result["results"], answer["results"]);
        assert_eq!(result["encrypted_output"], answer["encrypted_output"]);
    }
}

#[tokio::test]
async fn a_request_that_cannot_be_read_asks_nothing_of_the_service() {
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
        ("model", json!(""), "missing a model"),
    ] {
        let mut request = look(search.clone());
        request[field] = wrong;
        provider.request("bad", "web.request", request).await;
        let result = provider.last_event("bad").await;
        let message = result["message"].as_str().unwrap();
        assert!(message.contains(expected), "{message}");
    }
    provider.request("bad", "image.request", json!({})).await;
    assert_eq!(provider.last_event("bad").await["kind"], "failed");
    service.hears_nothing().await;
}

/// The request and the answer have the shape Codex uses.
#[tokio::test]
async fn an_image_comes_back_or_goes_into_a_file() {
    let service = Service::start().await;
    let mut provider = Harness::start(&service).await;
    let made = json!({ "created": 1, "data": [{ "b64_json": "aW1hZ2U=" }] });
    let whale = json!({ "prompt": "a blue whale" });
    provider.request("a", "image.request", whale.clone()).await;
    let request = service.request().await;
    assert!(request.head.starts_with("POST /images/generations"));
    assert_eq!(
        request.body,
        json!({ "prompt": "a blue whale", "background": "auto", "model": "gpt-image-2",
            "quality": "auto", "size": "auto" })
    );
    request.json(made.clone()).await;
    assert_eq!(provider.last_event("a").await["base64"], "aW1hZ2U=");

    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("whale.png");
    let sized = json!({ "prompt": "a blue whale", "size": "1024x1024", "file": file });
    provider.request("b", "image.request", sized).await;
    let request = service.request().await;
    assert_eq!(request.body["size"], "1024x1024");
    request.json(made).await;
    let saved = provider.last_event("b").await;
    assert_eq!(saved["file"], json!(file));
    assert!(saved.get("base64").is_none());
    assert_eq!(std::fs::read(&file).unwrap(), b"image");

    for (status, body, expected) in [
        ("200 OK", r#"{ "data": [] }"#, "no image"),
        ("429 Too Many Requests", "limit reached", "limit reached"),
    ] {
        provider.request("c", "image.request", whale.clone()).await;
        let request = service.request().await;
        request.answer(status, "application/json", body).await;
        let failed = provider.last_event("c").await;
        let message = failed["message"].as_str().unwrap();
        assert!(message.contains(expected), "{message}");
    }
}
