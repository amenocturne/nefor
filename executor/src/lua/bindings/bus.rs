//! Subscribe Lua handlers to the canonical bus, with or without a kind pattern.
//!
//! The subscription registry handles both raw and kind-filtered readers. Its job is
//! pure routing into Lua: keep a small, ordered list of (pattern, handler)
//! pairs with independent log cursors. Match each entry's `body.kind` against
//! each pattern and invoke matching handlers, from the first entry through
//! the live tail, including entries published by the subscriber itself.
//!
//! The match is intentionally trivial:
//! - pattern with no `*` → exact-string equality.
//! - pattern ending in `*` → prefix match on everything before the `*`.
//!
//! No globbing, no regex, no double-`*`. Per D-17, the routing primitive
//! stays as small as it can be — richer filtering belongs to the Lua
//! handler itself, which can re-inspect `body.from`, sub-fields of `body`,
//! or compose with other handlers.
//!
//! Handlers run in the engine's Lua VM (single-threaded), in the same
//! call site as `step`. Errors raised inside a handler are logged and
//! swallowed so a faulty handler can't take down the engine loop or
//! starve subsequent handlers.

use std::sync::{Arc, Mutex};

use mlua::{Function, Lua, RegistryKey, Table, Value};

use nefor_protocol::event_log::LogEntry;

use super::super::log::log_entry_to_lua_table_with;

/// One subscription kept in the registry. The function lives in the Lua
/// registry so its lifetime tracks the VM, not Rust references; we hold
/// the key. Pattern is parsed once at registration.
#[derive(Debug, Clone)]
pub struct Subscription {
    /// Match shape (exact or prefix).
    pub historical: bool,
    pub with_index: bool,
    pub pattern: Option<KindPattern>,
    /// Lua function to invoke. Borrowed back into a `Function` via the
    /// VM at dispatch time.
    pub handler: Arc<RegistryKey>,
    /// Zero-based index of the next entry to consider, matching or not.
    pub next_entry: usize,
    /// Append frontier at registration, independent of how far delivery has drained.
    pub attached_at: usize,
}

/// Closed set of supported pattern shapes. D-16 — match logic is enum
/// variants, not stringly-typed sniffing of the original pattern at
/// dispatch time.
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
/// `nefor.bus.on_event` binding (which writes) and the broker's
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
    /// picked up separately, starting at zero.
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
pub fn install_bus(
    lua: &Lua,
    nefor_tbl: &Table,
    subscriptions: SharedSubscriptions,
    log_len: impl Fn() -> mlua::Result<usize> + Send + Clone + 'static,
) -> mlua::Result<()> {
    install_bus_with_attachment(lua, nefor_tbl, subscriptions, move |_| log_len())
}

pub(crate) fn install_bus_with_attachment(
    lua: &Lua,
    nefor_tbl: &Table,
    subscriptions: SharedSubscriptions,
    attachment: impl Fn(&Lua) -> mlua::Result<usize> + Send + Clone + 'static,
) -> mlua::Result<()> {
    let bus = lua.create_table()?;

    bus.set(
        "set_resumed_predicate",
        lua.create_function(|lua, function: Function| {
            lua.set_app_data(ResumedPredicate(function));
            Ok(())
        })?,
    )?;

    let register = move |lua: &Lua, pattern, handler, historical, with_index| {
        let sub = Subscription {
            historical,
            with_index,
            pattern,
            handler: Arc::new(lua.create_registry_value(handler)?),
            next_entry: 0,
            attached_at: attachment(lua)?,
        };
        let mut guard = match subscriptions.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.push(sub);
        Ok(())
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
        register_event(
            lua,
            Some(KindPattern::parse(&pattern)),
            handler,
            false,
            false,
        )
    })?;
    bus.set("on_event", on_event)?;
    let register_fold = register.clone();
    bus.set(
        "on_fold",
        lua.create_function(move |lua, (handler, with_index): (Function, Value)| {
            register_fold(
                lua,
                None,
                handler,
                true,
                matches!(with_index, Value::Boolean(true)),
            )
        })?,
    )?;
    bus.set(
        "on_entry",
        lua.create_function(move |lua, handler: Function| {
            register(lua, None, handler, false, false)
        })?,
    )?;

    nefor_tbl.set("bus", bus)?;
    Ok(())
}

struct ResumedPredicate(Function);

pub(crate) fn is_resumed(lua: &Lua, position: usize) -> mlua::Result<bool> {
    let predicate = lua
        .app_data_ref::<ResumedPredicate>()
        .map(|predicate| predicate.0.clone());
    predicate.map_or(Ok(false), |predicate| predicate.call(position))
}

/// Deliver a snapshot of subscriptions through the exclusive log index
/// `end`. `load_entries` supplies only the needed range, without holding
/// the log lock during Lua calls. Each entry's `payload` is parsed as JSON to extract
/// `body.kind`; pattern-matching subscriptions are invoked with the
/// envelope as a Lua table.
///
/// Errors raised inside a handler are logged and swallowed (D-21a-style
/// — same policy as `dispatch`); subsequent handlers still run. Entries
/// whose payload is not parseable JSON, has no `body.kind`, etc., are
/// silently skipped by kind-filtered subscribers; raw subscribers see them.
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
        let resumed = match is_resumed(lua, index + 1) {
            Ok(value) => value,
            Err(error) => {
                tracing::error!(%error, "resumed predicate raised");
                continue;
            }
        };
        for sub in &snap {
            if (resumed && !sub.historical)
                || index < sub.next_entry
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
            if resumed {
                if let Err(error) = env.set("historical", true) {
                    tracing::error!(%error, "failed to mark resumed row");
                    continue;
                }
            }
            let before_attachment = index < sub.attached_at;
            let result = if sub.with_index {
                handler.call::<()>((env, before_attachment, index + 1))
            } else {
                handler.call::<()>((env, before_attachment))
            };
            if let Err(e) = result {
                tracing::error!(error = %e, ?kind, "bus subscription handler raised");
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

    fn setup() -> (Lua, SharedSubscriptions) {
        let lua = Lua::new();
        let subs: SharedSubscriptions = Arc::new(Mutex::new(EventSubscriptions::new()));
        let nefor = lua.create_table().unwrap();
        install_bus(&lua, &nefor, Arc::clone(&subs), || Ok(0)).unwrap();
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
}
