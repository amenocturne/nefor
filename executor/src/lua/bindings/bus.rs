//! Subscribe Lua handlers to the canonical bus, with or without a kind pattern.
//!
//! Raw readers can request an inclusive one-based starting position. Otherwise
//! readers start after the last append, even when delivery is behind. Handlers
//! run outside the log lock and may append or register more readers.

use std::sync::{Arc, Mutex};

use mlua::{Function, Lua, RegistryKey, Table, Value};

use crate::event_log::LogEntry;

use super::super::{callback_error::raised_for_row, log::log_entry_to_lua_table_with};

/// One subscription kept in the registry. The function lives in the Lua
/// registry so its lifetime tracks the VM, not Rust references; we hold
/// the key. Pattern is parsed once at registration.
#[derive(Debug, Clone)]
pub struct Subscription {
    /// Match shape (exact or prefix).
    pub pattern: Option<KindPattern>,
    /// Lua function to invoke. Borrowed back into a `Function` via the
    /// VM at dispatch time.
    pub handler: Arc<RegistryKey>,
    /// Zero-based index of the next entry to consider, matching or not.
    pub next_entry: usize,
}

/// Only these pattern shapes can be compiled; dispatch does not parse patterns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KindPattern {
    /// Exact equality: `body.kind == s`.
    Exact(String),
    /// Trailing-`*` wildcard: `body.kind` starts with `prefix`.
    Prefix(String),
}

impl KindPattern {
    /// Parse a pattern string. Trailing `*` becomes [`KindPattern::Prefix`];
    /// anything else is [`KindPattern::Exact`]. We don't reject mid-pattern
    /// `*` here — they fall through to exact match against the literal,
    /// which is the right "do nothing surprising" behaviour.
    pub fn parse(pattern: &str) -> Self {
        if let Some(prefix) = pattern.strip_suffix('*') {
            KindPattern::Prefix(prefix.to_owned())
        } else {
            KindPattern::Exact(pattern.to_owned())
        }
    }

    /// Returns true iff `kind` matches this pattern.
    pub fn matches(&self, kind: &str) -> bool {
        match self {
            KindPattern::Exact(s) => kind == s.as_str(),
            KindPattern::Prefix(p) => kind.starts_with(p.as_str()),
        }
    }
}

/// Shared subscription registry. Wrapped in an `Arc<Mutex<...>>` so the
/// `nefor.bus.on_event` binding (which writes) and the executor's
/// post-step dispatch (which reads) can share it without ownership
/// gymnastics.
#[derive(Debug, Default)]
pub struct EventSubscriptions {
    subs: Vec<Subscription>,
}

impl EventSubscriptions {
    /// Empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Earliest entry still owed to any subscription.
    pub fn next_entry(&self) -> Option<usize> {
        self.subs.iter().map(|s| s.next_entry).min()
    }

    /// Snapshot pending subscriptions in registration order. Advance them
    /// before calling Lua: errors do not retry, and new registrations are
    /// picked up separately.
    pub fn take_pending(&mut self, end: usize) -> Vec<Subscription> {
        self.subs
            .iter_mut()
            .filter(|s| s.next_entry < end)
            .map(|s| {
                let pending = s.clone();
                s.next_entry = end;
                pending
            })
            .collect()
    }

    /// Append a subscription.
    pub fn push(&mut self, sub: Subscription) {
        self.subs.push(sub);
    }
}

/// Shared handle alias.
pub type SharedSubscriptions = Arc<Mutex<EventSubscriptions>>;

/// Install the bus subscription functions onto `nefor_tbl`.
pub(crate) fn install_bus_with_attachment(
    lua: &Lua,
    nefor_tbl: &Table,
    subscriptions: SharedSubscriptions,
    attachment: impl Fn(&Lua) -> mlua::Result<usize> + Send + Clone + 'static,
) -> mlua::Result<()> {
    let bus = lua.create_table()?;

    let register = move |lua: &Lua, pattern, handler: Function, start: Option<usize>| {
        let end = attachment(lua)?;
        let next_entry = match start {
            None => end,
            Some(0) => return Err(mlua::Error::runtime("bus positions start at 1")),
            Some(position) => position - 1,
        };
        let sub = Subscription {
            pattern,
            handler: Arc::new(lua.create_registry_value(handler)?),
            next_entry,
        };
        subscriptions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(sub);
        Ok(end)
    };
    let register_event = register.clone();
    let on_event = lua.create_function(move |lua, (pattern, handler): (Value, Value)| {
        let pattern = match pattern {
            Value::String(s) => s.to_str()?.to_owned(),
            other => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.bus.on_event: pattern must be a string (got {})",
                    other.type_name(),
                )));
            }
        };
        let handler: Function = match handler {
            Value::Function(f) => f,
            other => {
                return Err(mlua::Error::runtime(format!(
                    "nefor.bus.on_event: handler must be a function (got {})",
                    other.type_name(),
                )));
            }
        };
        register_event(lua, Some(KindPattern::parse(&pattern)), handler, None)?;
        Ok(())
    })?;
    bus.set("on_event", on_event)?;
    bus.set(
        "on_entry",
        lua.create_function(move |lua, (handler, start): (Function, Option<usize>)| {
            register(lua, None, handler, start)
        })?,
    )?;

    nefor_tbl.set("bus", bus)?;
    Ok(())
}

/// Snapshot the subscriptions and load only the needed entries so Lua callbacks can run without
/// holding the log lock.
pub(crate) fn dispatch_subscriptions<'a>(
    lua: &Lua,
    subscriptions: &SharedSubscriptions,
    end: usize,
    load_entries: impl FnOnce(std::ops::Range<usize>) -> std::borrow::Cow<'a, [LogEntry]>,
) {
    let snap = subscriptions
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take_pending(end);
    let Some(start) = snap.iter().map(|s| s.next_entry).min() else {
        return;
    };
    let entries = load_entries(start..end);
    let filtered = snap.iter().any(|sub| sub.pattern.is_some());
    for (index, entry) in (start..end).zip(entries.iter()) {
        // Every subscriber gets its own table, but they share the payload
        // string: a large row is copied into Lua once, not once per handler.
        let mut payload = None;
        let kind = if filtered {
            extract_body_kind(&entry.payload)
        } else {
            None
        };
        for sub in &snap {
            if index < sub.next_entry
                || sub
                    .pattern
                    .as_ref()
                    .is_some_and(|pattern| !kind.as_ref().is_some_and(|kind| pattern.matches(kind)))
            {
                continue;
            }
            let handler: mlua::Function = match lua.registry_value(sub.handler.as_ref()) {
                Ok(f) => f,
                Err(e) => {
                    tracing::error!(error = %e, "bus.on_event handler missing from registry");
                    continue;
                }
            };
            let shared = match &payload {
                Some(shared) => Ok(shared),
                None => lua
                    .create_string(&entry.payload)
                    .map(|created| &*payload.insert(created)),
            };
            let env = match shared
                .and_then(|shared| log_entry_to_lua_table_with(lua, entry, shared.clone()))
            {
                Ok(t) => t,
                Err(e) => {
                    tracing::error!(error = %e, "failed to convert entry for handler");
                    continue;
                }
            };
            let result = if sub.pattern.is_some() {
                handler.call::<()>(env)
            } else {
                handler.call::<()>((env, index + 1))
            };
            if let Err(error) = result {
                raised_for_row(lua, "bus subscription", &error, &entry.payload);
            }
        }
    }
}

/// Extract `body.kind` from a JSON payload string. Returns `None` for
/// any failure to parse, missing fields, or non-string `kind` — the
/// dispatch path treats such entries as "no kind to match" and moves on.
pub(crate) fn extract_body_kind(payload: &str) -> Option<String> {
    // Scan past everything but `body.kind` without building it.
    #[derive(serde::Deserialize)]
    struct Envelope {
        body: Option<Body>,
    }
    #[derive(serde::Deserialize)]
    struct Body {
        kind: Option<serde_json::Value>,
    }
    let envelope: Envelope = serde_json::from_str(payload).ok()?;
    match envelope.body?.kind? {
        serde_json::Value::String(kind) => Some(kind),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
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
}
