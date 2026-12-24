use super::*;

#[test]
fn extract_body_kind_returns_string() {
    let p = r#"{"type":"event","from":"a","ts":"x","body":{"kind":"chat.input"}}"#;
    assert_eq!(extract_body_kind(p), Some("chat.input".to_string()));
}

#[test]
fn extract_body_kind_missing_returns_none() {
    let p = r#"{"type":"event","from":"a","ts":"x","body":{}}"#;
    assert_eq!(extract_body_kind(p), None);
}

#[test]
fn extract_body_kind_garbage_returns_none() {
    assert_eq!(extract_body_kind("not json"), None);
}

fn setup() -> (Lua, SharedSubscriptions) {
    let lua = Lua::new();
    let subs: SharedSubscriptions = Arc::new(Mutex::new(EventSubscriptions::new()));
    let nefor = lua.create_table().unwrap();
    install_bus_with_attachment(&lua, &nefor, Arc::clone(&subs), |_| Ok(0)).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    (lua, subs)
}

#[test]
fn parse_exact_pattern() {
    assert_eq!(
        KindPattern::parse("chat.input"),
        KindPattern::Exact("chat.input".into())
    );
}

#[test]
fn parse_prefix_pattern() {
    assert_eq!(
        KindPattern::parse("chat.*"),
        KindPattern::Prefix("chat.".into())
    );
}

#[test]
fn matches_exact() {
    let p = KindPattern::Exact("chat.input".into());
    assert!(p.matches("chat.input"));
    assert!(!p.matches("chat.input.x"));
    assert!(!p.matches("chat"));
}

#[test]
fn matches_prefix_includes_empty_suffix() {
    // `"chat.*"` accepts the bare prefix `"chat."` (no remaining tail).
    let p = KindPattern::Prefix("chat.".into());
    assert!(p.matches("chat."));
    assert!(p.matches("chat.input"));
    assert!(p.matches("chat.stream.delta"));
    assert!(!p.matches("chatx.input"));
}

#[test]
fn empty_prefix_matches_everything() {
    // `"*"` → Prefix("") matches any string.
    let p = KindPattern::parse("*");
    assert!(p.matches(""));
    assert!(p.matches("anything"));
}

#[test]
fn on_event_registers_subscription() {
    let (lua, subs) = setup();
    lua.load(r#"nefor.bus.on_event("chat.*", function(env) end)"#)
        .exec()
        .expect("ok");
    let mut guard = subs.lock().unwrap();
    assert_eq!(guard.next_entry(), Some(0));
    let snap = guard.take_pending(1);
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0].pattern, Some(KindPattern::Prefix("chat.".into())));
}

#[test]
fn on_event_rejects_non_string_pattern() {
    let (lua, _) = setup();
    let err = lua
        .load(r#"nefor.bus.on_event(42, function() end)"#)
        .exec()
        .expect_err("must reject");
    assert!(err.to_string().contains("pattern must be a string"));
}

#[test]
fn on_event_rejects_non_function_handler() {
    let (lua, _) = setup();
    let err = lua
        .load(r#"nefor.bus.on_event("k", 42)"#)
        .exec()
        .expect_err("must reject");
    assert!(err.to_string().contains("handler must be a function"));
}

#[test]
fn on_entry_cuts_at_append_even_when_delivery_is_behind() {
    let lua = Lua::new();
    let subs = Arc::new(Mutex::new(EventSubscriptions::new()));
    let nefor = lua.create_table().unwrap();
    install_bus_with_attachment(&lua, &nefor, Arc::clone(&subs), |_| Ok(2)).unwrap();
    lua.globals().set("nefor", nefor).unwrap();
    lua.load(
        r#"
        seen = ""
        cut = nefor.bus.on_entry(function(row, i)
            seen = seen .. row.payload .. i
        end, 1)
        nefor.bus.on_entry(function(row) seen = seen .. row.payload end)
    "#,
    )
    .exec()
    .unwrap();
    let rows = ["a", "b", "c"].map(|s| LogEntry::step(None, s.into()));
    for end in [1, 3, 3] {
        dispatch_subscriptions(&lua, &subs, end, |range| (&rows[range]).into());
    }
    assert_eq!(lua.globals().get::<usize>("cut").unwrap(), 2);
    assert_eq!(lua.globals().get::<String>("seen").unwrap(), "a1b2c3c");
}
