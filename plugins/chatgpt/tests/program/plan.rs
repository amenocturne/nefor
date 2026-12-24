//! What else a subscription has: the list of models, the limits, the web, images, and
//! conversations made short.

use serde_json::{json, Value};

use crate::program::{
    completed, failed, folder, gives, http, kinds, made, says, whole, Answer, Program,
};

/// One request of this kind, with this answer. Gives the request that the service got, and
/// the end.
async fn one(kind: &str, fields: Value, answer: Answer) -> (crate::program::Asked, Value) {
    let mut program = Program::start().await;
    program.request(kind, "1", fields).await;
    let mut asked = program.service.answer(&[answer]).await;
    let mut heard = program.hear_all().await;
    assert_eq!(heard.len(), 1, "{heard:?}");
    (asked.remove(0), heard.remove(0))
}

#[tokio::test]
async fn the_models_of_the_plan() {
    let list = json!({"models": [
        {"slug": "small", "supports_reasoning_summaries": true, "context_window": 10, "max_context_window": 20},
        // The service gives 0 for some.
        {"slug": "large", "supports_reasoning_summaries": false, "context_window": 0, "max_context_window": 0},
        {"slug": "new"},
    ]});
    let (asked, models) = one("models.list", json!({}), gives(list)).await;
    assert!(asked.line().starts_with("GET /models?client_version=0."));
    assert_eq!(asked.header("accept"), Some("text/event-stream"));
    assert_eq!(asked.header("authorization"), Some("Bearer token"));
    let levels = ["none", "minimal", "low", "medium", "high", "xhigh"];
    let expected = json!({
        "kind": "completed",
        "models": ["small", "large", "new"],
        "context_windows": {"small": 10},
        "max_context_windows": {"small": 20},
        "model_capabilities": {"small": {"reasoning": {"levels": levels, "default": "medium"}}},
    });
    assert_eq!(models, expected);

    let (_, failed) = one("models.list", json!({}), gives(json!({}))).await;
    assert_eq!(failed["message"], "the service returned no list of models");
}

#[tokio::test]
async fn what_is_left_of_the_plan() {
    let usage = json!({
        "plan_type": "plus",
        "rate_limit": {
            "allowed": true,
            "primary_window": {"used_percent": 12, "limit_window_seconds": 18000, "reset_at": 1_700_000_000},
            "secondary_window": {"used_percent": 3.5, "limit_window_seconds": 604_800, "reset_at": null},
        },
        "credits": {"has_credits": true, "unlimited": false, "balance": "5.5", "more": 1},
    });
    let (asked, limits) = one("limits.read", json!({}), gives(usage)).await;
    assert_eq!(asked.line(), "GET /usage");
    let expected = json!({
        "kind": "completed",
        "plan": "plus",
        "credits": {"has_credits": true, "unlimited": false, "balance": "5.5"},
        "windows": [
            {"id": "primary", "used_percent": 12.0, "window_seconds": 18000, "reset_at": 1_700_000_000},
            {"id": "secondary", "used_percent": 3.5, "window_seconds": 604_800},
        ],
    });
    assert_eq!(limits, expected);

    let nothing = json!({"plan_type": "free", "rate_limit": null, "credits": null});
    let (_, limits) = one("limits.read", json!({}), gives(nothing)).await;
    let expected = json!({"kind": "completed", "plan": "free", "windows": []});
    assert_eq!(limits, expected);
}

/// The backend of ChatGPT has the limits next to `/codex`, not under it.
#[tokio::test]
async fn the_limits_of_chatgpt_are_elsewhere() {
    let mut program = Program::start_at("/backend-api/codex/", folder(None), &[]).await;
    program.account().await;
    program.give("token").await;
    program.request("limits.read", "1", json!({})).await;
    let mut asked = program.service.asked().await;
    assert_eq!(asked.line(), "GET /backend-api/wham/usage");
    asked.answer(&gives(json!({}))).await;
    program.last().await;
    program.ask("2", json!({})).await;
    let asked = program.service.asked().await;
    assert_eq!(asked.line(), "POST /backend-api/codex/responses");
}

#[tokio::test]
async fn one_look_at_the_web() {
    let commands = json!({"search_query": [{"q": "ferries", "recency": 3, "domains": ["a.org"]}]});
    let request = json!({"model": "small", "conversation": "talk", "commands": commands});
    let found = json!({"output": "Found.", "encrypted_output": "sealed", "results": [{"ref_id": "turn0"}], "more": 1});
    let (asked, answer) = one("web.request", request.clone(), gives(found)).await;
    assert_eq!(asked.line(), "POST /alpha/search");
    assert_eq!(asked.header("accept"), Some("application/json"));
    let expected = json!({
        "id": "783490cf-89c4-852a-98f0-8822653966f9",
        "model": "small",
        "commands": commands,
        "settings": {"allowed_callers": ["direct"], "external_web_access": true},
    });
    assert_eq!(asked.json(), expected);
    let expected = json!({"kind": "completed", "text": "Found.", "encrypted_output": "sealed",
        "results": [{"ref_id": "turn0"}]});
    assert_eq!(answer, expected);

    let envelope = include_str!("../fixtures/web/provider-error-envelope.json");
    let (_, failed) = one("web.request", request.clone(), http("200 OK", envelope)).await;
    let message = failed["message"].as_str().unwrap();
    assert!(
        message.starts_with("the service could not look at the web: "),
        "{message}"
    );
    assert!(message.contains("invalid web reference"), "{message}");
    let (_, failed) = one("web.request", request, http("200 OK", "no JSON")).await;
    let message = failed["message"].as_str().unwrap();
    assert!(
        message.starts_with("could not read the answer: "),
        "{message}"
    );
}

/// A reference works only in the session that it comes from.
#[tokio::test]
async fn looks_without_a_conversation_share_one_session() {
    let mut program = Program::start().await;
    let mut session = async |conversation: Value| {
        let request = json!({"model": "small", "conversation": conversation, "commands": {}});
        program.request("web.request", "1", request).await;
        let found = gives(json!({"output": ""}));
        let asked = program.service.answer(&[found]).await;
        program.last().await;
        asked[0].json()["id"].take()
    };
    let first = session(Value::Null).await;
    assert_eq!(session(Value::Null).await, first);
    assert_ne!(session(json!("talk")).await, first);
}

/// The service says "OK" to it all the same.
#[tokio::test]
async fn a_screenshot_that_failed_is_a_failure() {
    let look =
        |commands: Value| json!({"model": "small", "conversation": "talk", "commands": commands});
    let shot = look(json!({"screenshot": [{"ref_id": "https://a.org/a.pdf", "pageno": 0}]}));
    let failure = include_str!("../fixtures/web/screenshot-direct-url-failure.json");
    let (_, failed) = one("web.request", shot.clone(), http("200 OK", failure)).await;
    assert_eq!(failed["kind"], "failed");
    let message = "web screenshot failed: provider could not resolve the screenshot call";
    assert_eq!(failed["message"], message);
    assert!(failed["text"]
        .as_str()
        .unwrap()
        .contains("Unable to resolve"));
    assert_eq!(failed["results"].as_array().unwrap().len(), 1);
    assert_eq!(failed["encrypted_output"], "opaque-screenshot-state");

    // What a page says about screenshots is not a failure.
    let open = look(json!({"open": [{"ref_id": "https://a.org"}]}));
    let (_, opened) = one("web.request", open, http("200 OK", failure)).await;
    assert_eq!(opened["kind"], "completed");
    let success = include_str!("../fixtures/web/screenshot-reference-success.json");
    let (_, shown) = one("web.request", shot, http("200 OK", success)).await;
    assert_eq!(shown["kind"], "completed");
}

#[tokio::test]
async fn an_image_comes_back_or_goes_to_a_file() {
    let made = || gives(json!({"data": [{"b64_json": "aW1hZ2U="}]}));
    let (asked, image) = one("image.request", json!({"prompt": " a whale "}), made()).await;
    assert_eq!(asked.line(), "POST /images/generations");
    let expected = json!({"prompt": "a whale", "background": "auto", "model": "gpt-image-2",
        "quality": "auto", "size": "auto"});
    assert_eq!(asked.json(), expected);
    assert_eq!(image, json!({"kind": "completed", "base64": "aW1hZ2U="}));

    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("whale.png");
    let options = json!({"prompt": "a whale", "background": "opaque", "model": "other",
        "quality": "high", "size": "1024x1024"});
    let mut request = options.clone();
    request["file"] = json!(file);
    let (asked, image) = one("image.request", request.clone(), made()).await;
    assert_eq!(asked.json(), options);
    assert_eq!(image, json!({"kind": "completed", "file": file}));
    assert_eq!(std::fs::read(&file).unwrap(), b"image");

    let missing = folder.path().join("no/whale.png");
    request["file"] = json!(missing);
    let (_, failed) = one("image.request", request.clone(), made()).await;
    let message = failed["message"].as_str().unwrap();
    assert!(message.starts_with(missing.to_str().unwrap()), "{message}");
    let nothing = gives(json!({"data": []}));
    let (_, failed) = one("image.request", request, nothing).await;
    assert_eq!(failed["message"], "the service returned no image");
}

#[tokio::test]
async fn a_conversation_becomes_a_checkpoint() {
    let sealed = |content: &str| json!({"type": "compaction", "encrypted_content": content});
    let context = json!({"provider": "lab", "format": "chatgpt.responses.output_items.v1", "model": "small",
        "artifact": {"items": [{"type": "reasoning", "encrypted_content": "sealed"}]}});
    let messages = json!([
        {"role": "system", "content": "Be kind."},
        {"role": "user", "content": "hi"},
        {"role": "assistant", "content": "Hello.", "provider_context": context},
    ]);
    let request = json!({"model": "small", "conversation": "talk", "messages": messages,
        "checkpoint": [sealed("old")], "tools": [{"name": "look"}], "options": {"service_tier": "fast"}});
    let mut new = sealed("new");
    new["id"] = "cmp".into();
    let answer = whole(&[made(0, new), completed()]);
    let (asked, checkpoint) = one("compaction.request", request.clone(), answer).await;
    let text = |role, kind, text| json!({"type": "message", "role": role, "content": [{"type": kind, "text": text}]});
    let expected = json!({
        "model": "small",
        "instructions": "Be kind.",
        // The sealed reasoning would only make it longer.
        "input": [sealed("old"), text("user", "input_text", "hi"), text("assistant", "output_text", "Hello."),
            {"type": "compaction_trigger"}],
        "tools": [{"type": "function", "name": "look", "description": "", "parameters": {}, "strict": false}],
        "tool_choice": "auto",
        "parallel_tool_calls": false,
        "reasoning": {"summary": "concise"},
        "store": false,
        "stream": true,
        "include": [],
        "service_tier": "priority",
        "prompt_cache_key": "e7dfd688-c0bd-8025-8998-bed31704b60a",
    });
    assert_eq!(asked.json(), expected);
    let expected = json!({"kind": "completed", "checkpoint": [sealed("new")]});
    assert_eq!(checkpoint, expected);

    let (_, end) = one("compaction.request", request.clone(), says("no")).await;
    assert_eq!(end["message"], "the service returned no checkpoint");
    let refused = whole(&[failed("bad input")]);
    let (_, end) = one("compaction.request", request, refused).await;
    assert_eq!(end["message"], "bad input");
}

/// Another kind of checkpoint, which goes back with its ID.
#[tokio::test]
async fn a_checkpoint_of_a_context() {
    let mut item = json!({"type": "context_compaction", "id": "cc", "encrypted_content": "sealed"});
    let kept = item.clone();
    item["status"] = "completed".into();
    let request = json!({"model": "small", "messages": []});
    let answer = whole(&[made(0, item), completed()]);
    let (_, end) = one("compaction.request", request, answer).await;
    assert_eq!(end["checkpoint"], json!([kept]));
    let mut program = Program::start().await;
    let request = json!({"checkpoint": [kept]});
    let (asked, heard) = program.converse(request, &[says("ok")]).await;
    assert_eq!(asked[0].json()["input"][0], kept);
    assert_eq!(kinds(&heard), ["text_delta", "usage", "completed"]);
}
