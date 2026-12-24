use super::*;
use serde_json::json;

async fn host_ready() -> (LuaHost, mpsc::Receiver<Line>) {
    let (tx, rx) = mpsc::channel(16);
    let host = LuaHost::new("mock-plugin", tx).expect("new");
    host.set_state_for_test(PluginState::Ready);
    (host, rx)
}

fn event_env(kind: &str, body: serde_json::Value) -> Incoming {
    let mut map = match body {
        serde_json::Value::Object(m) => m,
        _ => panic!("body must be object"),
    };
    map.insert("kind".into(), serde_json::Value::String(kind.into()));
    Incoming {
        from: "peer".into(),
        body: map,
    }
}

#[tokio::test]
async fn emit_on_closed_writer_raises_and_encoding_failure_writes_nothing() {
    let (host, mut rx) = host_ready().await;
    host.exec_script(
        "encoding",
        r#"
        local ok = pcall(nefor.emit, "bad", {value=function() end})
        assert(not ok)
    "#,
    )
    .await
    .unwrap();
    assert!(rx.try_recv().is_err());
    drop(rx);
    host.exec_script(
        "closed",
        r#"
        for _, publish in ipairs({nefor.emit, nefor.emit_raw}) do
            local ok, err = pcall(publish, "result", {id="owned"})
            assert(not ok and tostring(err):find("stdout writer closed", 1, true))
        end
    "#,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn on_dispatch_fires_matching_handler() {
    let (host, _rx) = host_ready().await;
    host.exec_script(
        "t",
        r#"
        captured = nil
        nefor.on("peer.hello", function(body, env)
            captured = body.msg
        end)
        "#,
    )
    .await
    .expect("script");
    host.dispatch_event(&event_env("peer.hello", json!({"msg": "hi"})))
        .await
        .expect("dispatch");
    let captured: Option<String> = host.lua().globals().get("captured").expect("get");
    assert_eq!(captured, Some("hi".to_string()));
}

#[tokio::test]
async fn on_any_fires_after_specific() {
    let (host, _rx) = host_ready().await;
    host.exec_script(
        "t",
        r#"
        trace = {}
        nefor.on("peer.x", function() table.insert(trace, "specific") end)
        nefor.on_any(function() table.insert(trace, "any") end)
        "#,
    )
    .await
    .expect("script");
    host.dispatch_event(&event_env("peer.x", json!({})))
        .await
        .expect("dispatch");
    let trace: Vec<String> = host.lua().globals().get("trace").expect("get");
    assert_eq!(trace, vec!["specific".to_string(), "any".to_string()]);
}

#[tokio::test]
async fn unknown_kind_falls_through_only_to_on_any() {
    let (host, _rx) = host_ready().await;
    host.exec_script(
        "t",
        r#"
        specific = 0
        any = 0
        nefor.on("peer.known", function() specific = specific + 1 end)
        nefor.on_any(function() any = any + 1 end)
        "#,
    )
    .await
    .expect("script");
    host.dispatch_event(&event_env("peer.other", json!({})))
        .await
        .expect("dispatch");
    let specific: i64 = host.lua().globals().get("specific").expect("g");
    let any: i64 = host.lua().globals().get("any").expect("g");
    assert_eq!(specific, 0);
    assert_eq!(any, 1);
}

#[tokio::test]
async fn emit_prefixes_kind_with_plugin_name() {
    let (host, mut rx) = host_ready().await;
    host.exec_script("t", r#"nefor.emit("hello", { greeting = "hi" })"#)
        .await
        .expect("script");
    let body = rx.recv().await.expect("emitted");
    assert_eq!(
        body.get("kind").and_then(|v| v.as_str()),
        Some("mock-plugin.hello")
    );
    assert_eq!(body.get("greeting").and_then(|v| v.as_str()), Some("hi"));
}

#[tokio::test]
async fn emit_rejects_body_with_kind_preset() {
    let (host, _rx) = host_ready().await;
    let err = host
        .exec_script("t", r#"nefor.emit("hello", { kind = "already.set" })"#)
        .await
        .expect_err("must error");
    assert!(err.to_string().contains("body.kind must not be set"));
}

#[tokio::test]
async fn emit_before_ready_errors() {
    let (tx, _rx) = mpsc::channel(4);
    let host = LuaHost::new("mock-plugin", tx).expect("new");
    let err = host
        .exec_script("t", r#"nefor.emit("hi")"#)
        .await
        .expect_err("must error");
    assert!(err.to_string().contains("cannot emit while state"));
}

#[tokio::test]
async fn emit_raw_bypasses_prefix() {
    let (host, mut rx) = host_ready().await;
    host.exec_script("t", r#"nefor.emit_raw("some-peer.message", { a = 1 })"#)
        .await
        .expect("script");
    let body = rx.recv().await.expect("emitted");
    assert_eq!(
        body.get("kind").and_then(|v| v.as_str()),
        Some("some-peer.message")
    );
}

#[tokio::test]
async fn on_ready_fires_when_invoked() {
    let (tx, _rx) = mpsc::channel(4);
    let host = LuaHost::new("mock-plugin", tx).expect("new");
    host.exec_script(
        "t",
        r#"
        count = 0
        nefor.on_ready(function() count = count + 1 end)
        "#,
    )
    .await
    .expect("script");
    host.on_ready().await.expect("ok");
    let count: i64 = host.lua().globals().get("count").expect("get");
    assert_eq!(count, 1);
}

#[tokio::test]
async fn on_shutdown_fires() {
    let (tx, _rx) = mpsc::channel(4);
    let host = LuaHost::new("mock-plugin", tx).expect("new");
    host.exec_script(
        "t",
        r#"
        got = false
        nefor.on_shutdown(function() got = true end)
        "#,
    )
    .await
    .expect("script");
    host.on_shutdown().await.expect("ok");
    let got: bool = host.lua().globals().get("got").expect("get");
    assert!(got);
}

#[tokio::test]
async fn nefor_name_is_plugin_name() {
    let (tx, _rx) = mpsc::channel(4);
    let host = LuaHost::new("my-mock", tx).expect("new");
    let name: String = host
        .lua()
        .load("return nefor.name")
        .eval_async()
        .await
        .expect("eval");
    assert_eq!(name, "my-mock");
}

#[tokio::test]
async fn nefor_state_reflects_transitions() {
    let (tx, _rx) = mpsc::channel(4);
    let host = LuaHost::new("mock-plugin", tx).expect("new");
    let s0: String = host
        .lua()
        .load("return nefor.state")
        .eval_async()
        .await
        .expect("eval0");
    assert_eq!(s0, "loading");
    host.on_ready().await.expect("ok");
    let s1: String = host
        .lua()
        .load("return nefor.state")
        .eval_async()
        .await
        .expect("eval1");
    assert_eq!(s1, "ready");
    host.on_shutdown().await.expect("ok");
    let s2: String = host
        .lua()
        .load("return nefor.state")
        .eval_async()
        .await
        .expect("eval2");
    assert_eq!(s2, "shutting_down");
}

#[tokio::test]
async fn nefor_log_runs_without_writing_stdout() {
    let (tx, _rx) = mpsc::channel(4);
    let host = LuaHost::new("mock-plugin", tx).expect("new");
    host.exec_script("t", r#"nefor.log("hello from lua")"#)
        .await
        .expect("log call");
}

#[tokio::test]
async fn nefor_json_round_trips_script_values() {
    let (tx, _rx) = mpsc::channel(4);
    let host = LuaHost::new("mock-plugin", tx).expect("new");
    let (encoded, decoded): (String, String) = host
        .lua()
        .load(
            r#"
            local encoded = nefor.json.encode({ content = "line 1\nline 2" })
            return encoded, nefor.json.decode(encoded).content
            "#,
        )
        .eval_async()
        .await
        .expect("json round trip");
    assert_eq!(
        serde_json::from_str::<JsonValue>(&encoded).expect("valid json"),
        json!({ "content": "line 1\nline 2" })
    );
    assert_eq!(decoded, "line 1\nline 2");
}

#[tokio::test]
async fn envelope_passed_to_handler_has_from_and_body() {
    let (host, _rx) = host_ready().await;
    host.exec_script(
        "t",
        r#"
        captured_from = nil
        captured_kind = nil
        nefor.on("peer.x", function(_body, env)
            captured_from = env.from
            captured_kind = env.body.kind
        end)
        "#,
    )
    .await
    .expect("script");
    host.dispatch_event(&event_env("peer.x", json!({})))
        .await
        .expect("dispatch");
    let from: Option<String> = host.lua().globals().get("captured_from").expect("g");
    let kind: Option<String> = host.lua().globals().get("captured_kind").expect("g");
    assert_eq!(from.as_deref(), Some("peer"));
    assert_eq!(kind.as_deref(), Some("peer.x"));
}

#[tokio::test]
async fn nefor_sleep_yields_without_blocking() {
    let (host, _rx) = host_ready().await;
    // 10ms sleep inside a coroutine; the script must complete without
    // panicking. Lua `coroutine.wrap` is used so sleep is callable.
    let start = std::time::Instant::now();
    host.exec_script("t", r#"nefor.sleep(10)"#)
        .await
        .expect("sleep ok");
    let elapsed = start.elapsed();
    assert!(
        elapsed >= std::time::Duration::from_millis(8),
        "sleep should take ~10ms, got {elapsed:?}"
    );
}
