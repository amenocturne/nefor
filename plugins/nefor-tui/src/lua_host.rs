//! Lua VM that hosts the user's `tui.start { initial_state, view, update }`.
//!
//! Phase 1 surface:
//! - `tui.text   { content, key?, style?, wrap? }`     → tagged Lua table
//! - `tui.column { children, gap?, key? }`             → tagged Lua table
//! - `tui.padding { value | {top,right,bottom,left}, child, key? }`
//! - `tui.start  { initial_state, view, update }`      → registers handlers
//!
//! View / update / state are kept in the Lua registry. The Rust engine
//! pulls the registry-stored values for each render and dispatch.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use mlua::{Lua, LuaSerdeExt, RegistryKey, Table, Value};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::desc::{from_lua_table, WidgetDescription, KIND_FIELD};
use crate::error::TuiError;
use crate::fs::install_fs;
use crate::scrollable::GeoCache;

/// One queued scroll command produced by a Lua call to `tui.scroll_to /
/// scroll_by / scroll_into_view`. The engine drains the queue after each
/// `dispatch` call and applies the commands to the reconciled tree.
///
/// Decoupling this through a queue keeps Lua's `update` pure — the side
/// effects of scroll changes are visible only after `dispatch` returns,
/// matching the `side_effects` model used elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrollCommand {
    /// Set absolute offset.
    To { key: String, offset: u16 },
    /// Apply a relative delta (positive = down).
    By { key: String, delta: i32 },
    /// Move the named scrollable to its bottom (chat-transcript intent).
    IntoView { key: String },
    /// Move only far enough to reveal a half-open vertical content range.
    Reveal { key: String, start: u16, end: u16 },
}

/// Snapshot of every scrollable's current geometry, keyed by user_key.
/// The engine refreshes this map after every render so `tui.scroll_position`
/// reads reflect the most recently painted frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScrollPositionSnapshot {
    pub offset: u16,
    pub max: u16,
    pub viewport_size: u16,
    /// Inner width available to children after scrollbar gutter is
    /// subtracted. Used by Lua's `tui.measure` to match the exact
    /// width the scrollable's layout pass gives its content.
    pub inner_width: u16,
}

pub type ScrollPositionMap = HashMap<String, ScrollPositionSnapshot>;

#[derive(Default)]
struct StartedState {
    state_key: Option<RegistryKey>,
    view_key: Option<RegistryKey>,
    update_key: Option<RegistryKey>,
    on_link_key: Option<RegistryKey>,
}

/// Side-effect record returned from `update` (or queued via the
/// imperative `tui.emit` helper). Phase 6 adds NCP egress (`Emit`); the
/// engine drains the list after every `dispatch` and acts on each entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideEffect {
    /// Exit the run loop on the next `render_if_dirty` call.
    Exit,
    /// Emit an NCP `event`-shaped envelope from this plugin. The body
    /// MUST contain a `kind` string per the protocol; the engine wraps
    /// it as a `PluginOutgoing::event(body)` and writes it to stdout.
    /// `target_hint` is documentation-only at the plugin layer — actual
    /// per-peer delivery is the engine's broker / Lua-side example agent
    /// transforms job (see `examples/nefor-agent/ncp.lua`'s prefix-targeting).
    Emit {
        target_hint: Option<String>,
        body: JsonMap<String, JsonValue>,
    },
    /// Dispatch a local reducer message after a monotonic delay. The message
    /// never leaves the TUI process; delayed handlers must still validate a
    /// token in state because a later action may supersede the timer.
    DispatchAfter {
        delay_ms: u64,
        body: JsonMap<String, JsonValue>,
    },
}

pub struct LuaHost {
    lua: Lua,
    started: Arc<Mutex<StartedState>>,
    /// Queue of scroll commands produced by the Lua API surface. Drained
    /// by the engine after every `dispatch` so the side effects show up
    /// on the next render.
    scroll_queue: Arc<Mutex<Vec<ScrollCommand>>>,
    /// Snapshot of every scrollable's current geometry. Engine writes;
    /// Lua reads via `tui.scroll_position(key)`.
    scroll_positions: Arc<Mutex<ScrollPositionMap>>,
    /// Queue of NCP `event`-shaped envelopes that Lua produced via the
    /// imperative `tui.emit` API. Drained by the engine after every
    /// `dispatch` and written to stdout. Side-effects returned from
    /// `update` are layered on top — the engine merges both before
    /// flushing to the writer.
    emit_queue: Arc<Mutex<Vec<SideEffect>>>,
    /// Frame-clock value the engine installs before each dispatch /
    /// render. Lua reads it via `tui.now_ms()` so timing-sensitive
    /// composition (run-panel linger windows, cooldowns, time-since-X
    /// labels) sees the same monotonic clock the animation sampler does
    /// — including any synthetic `Engine::advance_time` offset tests
    /// install. No Lua-side `os.time()` round-trip; one source of truth.
    now_ms: Arc<AtomicU64>,
    /// Per-scrollable-key geometry caches for `tui.virtual_scroll_prepare`.
    /// Separate from the reconciled instance state — the geo cache is
    /// purely a Lua-side helper for virtual-scroll widgets that estimate
    /// heights on the Lua side and delegate the math to Rust.
    #[allow(dead_code)]
    geo_caches: Arc<Mutex<HashMap<String, GeoCache>>>,
    /// Terminal dimensions the engine writes after each resize.
    /// Lua reads via `tui.dimensions()`.
    term_width: Arc<AtomicU16>,
    term_height: Arc<AtomicU16>,
}

impl LuaHost {
    /// Create the VM and install the `tui` global.
    pub fn new() -> Result<Self, TuiError> {
        let lua = Lua::new();
        let started = Arc::new(Mutex::new(StartedState::default()));
        let scroll_queue: Arc<Mutex<Vec<ScrollCommand>>> = Arc::new(Mutex::new(Vec::new()));
        let scroll_positions: Arc<Mutex<ScrollPositionMap>> =
            Arc::new(Mutex::new(ScrollPositionMap::new()));
        let emit_queue: Arc<Mutex<Vec<SideEffect>>> = Arc::new(Mutex::new(Vec::new()));
        let now_ms: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
        let geo_caches: Arc<Mutex<HashMap<String, GeoCache>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let term_width: Arc<AtomicU16> = Arc::new(AtomicU16::new(0));
        let term_height: Arc<AtomicU16> = Arc::new(AtomicU16::new(0));
        install_tui(
            &lua,
            Arc::clone(&started),
            Arc::clone(&scroll_queue),
            Arc::clone(&scroll_positions),
            Arc::clone(&emit_queue),
            Arc::clone(&now_ms),
            Arc::clone(&geo_caches),
            Arc::clone(&term_width),
            Arc::clone(&term_height),
        )?;
        // `nefor.fs.list_dir` — a Rust-backed readdir, used by chat.lua's
        // @-path autocomplete. Stays separate from the `tui` table so the
        // namespace stays meaningful: `tui.*` is TUI primitives, `nefor.*`
        // is engine / runtime services that happen to be available in
        // this plugin's VM too. The chat.lua composition was the trigger
        // (parallel-test fork contention on `io.popen("ls …")`) but a
        // generic readdir is broad enough to live under the runtime
        // namespace rather than `tui.fs`.
        let nefor = lua.create_table()?;
        install_fs(&lua, &nefor)?;
        // NCP bodies are converted with mlua's serde bridge. Preserve and
        // expose JSON array identity (especially `[]` versus `{}`) to shared
        // Lua code. Local transcript projection uses the same bridge to render
        // structured message content as JSON.
        let json = lua.create_table()?;
        let encode = lua.create_function(|lua, value: Value| {
            let value: JsonValue = lua.from_value(value)?;
            serde_json::to_string(&value)
                .map_err(|err| mlua::Error::runtime(format!("nefor.json.encode: {err}")))
        })?;
        json.set("encode", encode)?;
        let array_metatable = lua.array_metatable();
        let is_array = lua.create_function(move |_, value: Value| {
            Ok(matches!(value, Value::Table(ref table)
                if table.metatable().is_some_and(|mt| mt.to_pointer() == array_metatable.to_pointer())))
        })?;
        json.set("is_array", is_array)?;
        let array_metatable = lua.array_metatable();
        let mark_array = lua.create_function(move |_, table: Table| {
            table.set_metatable(Some(array_metatable.clone()));
            Ok(table)
        })?;
        json.set("mark_array", mark_array)?;
        nefor.set("json", json)?;
        lua.globals().set("nefor", nefor)?;
        Ok(LuaHost {
            lua,
            started,
            scroll_queue,
            scroll_positions,
            emit_queue,
            now_ms,
            geo_caches,
            term_width,
            term_height,
        })
    }

    /// Publish the engine's current frame-clock to Lua. The engine calls
    /// this before every `dispatch` and render so `tui.now_ms()` returns
    /// the same value the animation sampler sees, including the
    /// `Engine::advance_time` offset tests use.
    pub fn set_now_ms(&self, now_ms: u64) {
        self.now_ms.store(now_ms, Ordering::Relaxed);
    }

    /// Publish the engine's terminal dimensions so `tui.dimensions()`
    /// returns up-to-date values. Called on init and after each resize.
    pub fn set_dimensions(&self, width: u16, height: u16) {
        self.term_width.store(width, Ordering::Relaxed);
        self.term_height.store(height, Ordering::Relaxed);
    }

    /// Drain queued NCP egress so the engine can flush them to stdout.
    /// Returns the list in submission order.
    pub fn take_emit_queue(&self) -> Vec<SideEffect> {
        let mut q = lock(&self.emit_queue);
        std::mem::take(&mut *q)
    }

    /// Drain any scroll commands that Lua queued during the most recent
    /// `dispatch`. The engine processes the returned list against its
    /// reconciled tree.
    pub fn take_scroll_commands(&self) -> Vec<ScrollCommand> {
        let mut q = lock(&self.scroll_queue);
        std::mem::take(&mut *q)
    }

    /// Snapshot the engine's most recently observed scroll positions
    /// into the shared map so `tui.scroll_position` returns up-to-date
    /// data on the next Lua call.
    pub fn write_scroll_positions(&self, snapshot: ScrollPositionMap) {
        let mut p = lock(&self.scroll_positions);
        *p = snapshot;
    }

    /// Borrow the underlying VM. Useful for integration tests that load
    /// scenarios directly.
    pub fn lua(&self) -> &Lua {
        &self.lua
    }

    /// Clone the registry-held composition state table. Integration tests
    /// and embedders can inspect public reducer behavior without reaching
    /// into private registry keys or parsing rendered text.
    pub fn state_table(&self) -> Result<Table, TuiError> {
        let started = lock(&self.started);
        let state_key = started.state_key.as_ref().ok_or(TuiError::NotStarted)?;
        match self.lua.registry_value(state_key)? {
            Value::Table(table) => Ok(table),
            other => Err(TuiError::InvalidDesc(format!(
                "composition state must be a table (got {})",
                other.type_name()
            ))),
        }
    }

    /// Optional user-owned activation. Nil declines; a table accepts and replaces
    /// state exactly like update. Callback failures are returned as diagnostics.
    pub fn activate_link(&self, destination: &str) -> Result<Vec<SideEffect>, String> {
        let call = || -> mlua::Result<Vec<SideEffect>> {
            let (callback, state) = {
                let started = lock(&self.started);
                let key = started
                    .on_link_key
                    .as_ref()
                    .ok_or_else(|| mlua::Error::runtime("no on_link callback configured"))?;
                let state_key = started
                    .state_key
                    .as_ref()
                    .ok_or_else(|| mlua::Error::runtime("TUI not started"))?;
                (
                    self.lua.registry_value::<mlua::Function>(key)?,
                    self.lua.registry_value::<Value>(state_key)?,
                )
            };
            let (next, effects): (Value, Value) = callback.call((destination, state))?;
            match next {
                Value::Nil => return Err(mlua::Error::runtime("on_link declined activation")),
                Value::Table(_) => {}
                _ => {
                    return Err(mlua::Error::runtime(
                        "on_link must return a state table or nil",
                    ))
                }
            }
            let effects = parse_side_effects(&self.lua, effects);
            let next_key = self.lua.create_registry_value(next)?;
            let mut started = lock(&self.started);
            if let Some(old) = started.state_key.replace(next_key) {
                self.lua.remove_registry_value(old)?;
            }
            Ok(effects)
        };
        call().map_err(|error| error.to_string())
    }

    /// Whether `tui.start` has been called.
    pub fn started(&self) -> bool {
        let s = lock(&self.started);
        s.view_key.is_some() && s.update_key.is_some() && s.state_key.is_some()
    }

    /// Load a Lua source string. Use this to bootstrap a scenario in
    /// tests; the source is expected to call `tui.start { ... }` exactly
    /// once.
    pub fn load_source(&self, name: &str, source: &str) -> Result<(), TuiError> {
        self.lua.load(source).set_name(name).exec()?;
        if !self.started() {
            return Err(TuiError::NotStarted);
        }
        Ok(())
    }

    /// Run `view(state)` and convert the returned table to a
    /// [`WidgetDescription`].
    pub fn render_view(&self) -> Result<WidgetDescription, TuiError> {
        let (view, state) = {
            let started = lock(&self.started);
            let view_key = started.view_key.as_ref().ok_or(TuiError::NotStarted)?;
            let state_key = started.state_key.as_ref().ok_or(TuiError::NotStarted)?;
            let view: mlua::Function = self.lua.registry_value(view_key)?;
            let state: Value = self.lua.registry_value(state_key)?;
            (view, state)
        };
        let returned: Value = view.call(state)?;
        let table = match returned {
            Value::Table(t) => t,
            other => {
                return Err(TuiError::InvalidDesc(format!(
                    "view must return a widget table (got {})",
                    other.type_name()
                )));
            }
        };
        from_lua_table(&table)
    }

    /// Convert an NCP event body (`{ kind = "...", ... }`, JSON-shaped)
    /// to a Lua table suitable for [`Self::dispatch`]. The conversion
    /// goes through serde so nested objects/arrays / numbers / strings
    /// land as native Lua types.
    pub fn body_to_msg_table(&self, body: &JsonMap<String, JsonValue>) -> Result<Table, TuiError> {
        let value = JsonValue::Object(body.clone());
        let lua_val: Value = self.lua.to_value(&value)?;
        let Value::Table(t) = lua_val else {
            return Err(TuiError::InvalidDesc(
                "internal: body_to_msg_table: top-level NCP body must be a JSON object".into(),
            ));
        };
        Ok(t)
    }

    /// Dispatch a message through `update(msg, state)`. Returns the side-
    /// effect list (Exit / Emit). Unknown kinds are tracing-warned and
    /// dropped.
    pub fn dispatch(&self, msg: Table) -> Result<Vec<SideEffect>, TuiError> {
        let (update, state) = {
            let started = lock(&self.started);
            let update_key = started.update_key.as_ref().ok_or(TuiError::NotStarted)?;
            let state_key = started.state_key.as_ref().ok_or(TuiError::NotStarted)?;
            let update: mlua::Function = self.lua.registry_value(update_key)?;
            let state: Value = self.lua.registry_value(state_key)?;
            (update, state)
        };
        let result: mlua::MultiValue = update.call((msg, state))?;
        let mut iter = result.into_iter();
        let new_state = iter.next().unwrap_or(Value::Nil);
        let effects_val = iter.next().unwrap_or(Value::Nil);

        // Replace stored state.
        let new_state_key = self.lua.create_registry_value(new_state)?;
        {
            let mut started = lock(&self.started);
            if let Some(old) = started.state_key.take() {
                self.lua.remove_registry_value(old)?;
            }
            started.state_key = Some(new_state_key);
        }

        Ok(parse_side_effects(&self.lua, effects_val))
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| {
        tracing::error!("nefor-tui: mutex poisoned; recovering for best-effort progress");
        poisoned.into_inner()
    })
}

fn parse_side_effects(lua: &Lua, v: Value) -> Vec<SideEffect> {
    let table = match v {
        Value::Nil => return Vec::new(),
        Value::Table(t) => t,
        other => {
            tracing::warn!(
                got = other.type_name(),
                "update returned non-table side_effects; ignoring"
            );
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    let len = table.raw_len();
    for i in 1..=len {
        let entry: Value = match table.get(i) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, index = i, "failed to read side-effect entry");
                continue;
            }
        };
        let entry_t = match entry {
            Value::Table(t) => t,
            other => {
                tracing::warn!(
                    got = other.type_name(),
                    "side-effect must be a table; skipping"
                );
                continue;
            }
        };
        let kind: Option<String> = match entry_t.get::<Value>("kind") {
            Ok(Value::String(s)) => s.to_str().ok().map(|c| c.to_string()),
            _ => None,
        };
        match kind.as_deref() {
            Some("exit") => out.push(SideEffect::Exit),
            // `send_to` / `emit` — both shapes are accepted, both produce
            // a `SideEffect::Emit`. The body is converted from Lua to
            // serde_json::Value via mlua's serde bridge.
            Some("send_to") | Some("emit") => match parse_emit_entry(lua, &entry_t) {
                Ok(eff) => out.push(eff),
                Err(e) => tracing::warn!(error = %e, "failed to parse emit/send_to side-effect"),
            },
            Some("dispatch_after") => match parse_dispatch_after_entry(lua, &entry_t) {
                Ok(eff) => out.push(eff),
                Err(e) => tracing::warn!(error = %e, "failed to parse dispatch_after side-effect"),
            },
            Some(other) => {
                tracing::warn!(kind = other, "unknown side-effect kind; ignoring");
            }
            None => {
                tracing::warn!("side-effect missing `kind`; ignoring");
            }
        }
    }
    out
}

fn parse_dispatch_after_entry(lua: &Lua, entry: &Table) -> mlua::Result<SideEffect> {
    let delay_ms = entry.get::<u64>("delay_ms")?;
    let body_val: Value = entry.get("body")?;
    let body_json: JsonValue = lua.from_value(body_val)?;
    let JsonValue::Object(body) = body_json else {
        return Err(mlua::Error::runtime(
            "dispatch_after: `body` must be a JSON object (Lua table with string keys)",
        ));
    };
    Ok(SideEffect::DispatchAfter { delay_ms, body })
}

/// Convert a `{ kind = "send_to" | "emit", target?: string, body: table }`
/// Lua table into a [`SideEffect::Emit`]. Errors propagate so the caller
/// can log a precise reason.
fn parse_emit_entry(lua: &Lua, entry: &Table) -> mlua::Result<SideEffect> {
    let target_hint: Option<String> = match entry.get::<Value>("target") {
        Ok(Value::String(s)) => s.to_str().ok().map(|c| c.to_string()),
        // Backwards-compat: chat.lua may use `plugin = "..."`.
        _ => match entry.get::<Value>("plugin") {
            Ok(Value::String(s)) => s.to_str().ok().map(|c| c.to_string()),
            _ => None,
        },
    };
    let body_val: Value = entry.get("body")?;
    let body_json: JsonValue = lua.from_value(body_val)?;
    let JsonValue::Object(map) = body_json else {
        return Err(mlua::Error::runtime(
            "send_to/emit: `body` must be a JSON object (Lua table with string keys)",
        ));
    };
    Ok(SideEffect::Emit {
        target_hint,
        body: map,
    })
}

#[allow(clippy::too_many_arguments)]
fn install_tui(
    lua: &Lua,
    started: Arc<Mutex<StartedState>>,
    scroll_queue: Arc<Mutex<Vec<ScrollCommand>>>,
    scroll_positions: Arc<Mutex<ScrollPositionMap>>,
    emit_queue: Arc<Mutex<Vec<SideEffect>>>,
    now_ms: Arc<AtomicU64>,
    geo_caches: Arc<Mutex<HashMap<String, GeoCache>>>,
    term_width: Arc<AtomicU16>,
    term_height: Arc<AtomicU16>,
) -> Result<(), TuiError> {
    let tui = lua.create_table()?;

    // tui.text { content, key?, style?, wrap? }
    let text_fn = lua.create_function(|lua, args: Table| {
        args.set(KIND_FIELD, "text")?;
        let _ = lua;
        Ok(args)
    })?;
    tui.set("text", text_fn)?;

    // tui.spans { spans = { { text=, fg=, bg=, bold=, italic=, ... } }, wrap?, key? }
    let spans_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "spans")?;
        Ok(args)
    })?;
    tui.set("spans", spans_fn)?;

    // tui.markdown { source, theme?, wrap?, key? }
    let markdown_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "markdown")?;
        Ok(args)
    })?;
    tui.set("markdown", markdown_fn)?;

    // tui.animation { frames, duration_ms, iterations?, direction?, key? }
    let animation_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "animation")?;
        Ok(args)
    })?;
    tui.set("animation", animation_fn)?;

    // tui.column { children, gap?, key? }
    let column_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "column")?;
        Ok(args)
    })?;
    tui.set("column", column_fn)?;

    // tui.row { children, gap?, key? }
    let row_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "row")?;
        Ok(args)
    })?;
    tui.set("row", row_fn)?;

    // tui.padding { value | {top,right,bottom,left}, child, key? }
    let padding_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "padding")?;
        Ok(args)
    })?;
    tui.set("padding", padding_fn)?;

    // tui.stack { children, key? }
    let stack_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "stack")?;
        Ok(args)
    })?;
    tui.set("stack", stack_fn)?;

    // tui.expanded { flex?, fit? = "tight"|"loose", child, key? }
    let expanded_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "expanded")?;
        Ok(args)
    })?;
    tui.set("expanded", expanded_fn)?;

    // tui.spacer { flex?, key? }
    let spacer_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "spacer")?;
        Ok(args)
    })?;
    tui.set("spacer", spacer_fn)?;

    // tui.fill { char, style?, key? } — repeating-character fill that
    // claims the parent's full constraints. Composes with `tui.expanded`
    // + `tui.text` to draw bordered boxes from box-drawing glyphs.
    let fill_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "fill")?;
        Ok(args)
    })?;
    tui.set("fill", fill_fn)?;

    // tui.constrained { min_width?, max_width?, min_height?, max_height?, child, key? }
    let constrained_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "constrained")?;
        Ok(args)
    })?;
    tui.set("constrained", constrained_fn)?;

    // tui.align { alignment?, child, key? }
    let align_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "align")?;
        Ok(args)
    })?;
    tui.set("align", align_fn)?;

    // tui.anchored { anchor?, offset_x?, offset_y?, width?, height?, child, key? }
    let anchored_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "anchored")?;
        Ok(args)
    })?;
    tui.set("anchored", anchored_fn)?;

    // tui.text_input { key, value?, focused?, on_change?, on_submit?,
    //                  min_lines?, max_lines?, placeholder?, cursor_blink?,
    //                  style? }
    let text_input_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "text_input")?;
        Ok(args)
    })?;
    tui.set("text_input", text_input_fn)?;

    // tui.scrollable { key, child, stick_to?, on_scroll?, scrollbar?, style? }
    let scrollable_fn = lua.create_function(|_, args: Table| {
        args.set(KIND_FIELD, "scrollable")?;
        Ok(args)
    })?;
    tui.set("scrollable", scrollable_fn)?;

    // ── Scroll-control APIs ──────────────────────────────────────────
    //
    // All four helpers funnel through the shared `scroll_queue` /
    // `scroll_positions` channels — Lua never holds a widget instance.
    // Missing keys raise a Lua error so config bugs surface immediately
    // (per spec: "if the key doesn't resolve, error to Lua — surfaces
    // config bugs early").

    let queue_for_to = Arc::clone(&scroll_queue);
    let scroll_to_fn =
        lua.create_function(move |_, (key, offset): (String, i64)| -> mlua::Result<()> {
            if !(0..=u16::MAX as i64).contains(&offset) {
                return Err(mlua::Error::runtime(format!(
                    "tui.scroll_to: `offset` must be in 0..=65535 (got {offset})"
                )));
            }
            lock(&queue_for_to).push(ScrollCommand::To {
                key,
                offset: offset as u16,
            });
            Ok(())
        })?;
    tui.set("scroll_to", scroll_to_fn)?;

    let queue_for_by = Arc::clone(&scroll_queue);
    let scroll_by_fn =
        lua.create_function(move |_, (key, delta): (String, i64)| -> mlua::Result<()> {
            if !(i32::MIN as i64..=i32::MAX as i64).contains(&delta) {
                return Err(mlua::Error::runtime(format!(
                    "tui.scroll_by: `delta` must fit in i32 (got {delta})"
                )));
            }
            lock(&queue_for_by).push(ScrollCommand::By {
                key,
                delta: delta as i32,
            });
            Ok(())
        })?;
    tui.set("scroll_by", scroll_by_fn)?;

    let queue_for_into = Arc::clone(&scroll_queue);
    let scroll_into_view_fn = lua.create_function(move |_, key: String| -> mlua::Result<()> {
        lock(&queue_for_into).push(ScrollCommand::IntoView { key });
        Ok(())
    })?;
    tui.set("scroll_into_view", scroll_into_view_fn)?;

    let queue_for_reveal = Arc::clone(&scroll_queue);
    let reveal_fn = lua.create_function(
        move |_, (key, start, end): (String, u16, u16)| -> mlua::Result<()> {
            if end < start {
                return Err(mlua::Error::runtime(format!(
                    "tui.scroll_reveal: `end` must be >= `start` (got {start}..{end})"
                )));
            }
            lock(&queue_for_reveal).push(ScrollCommand::Reveal { key, start, end });
            Ok(())
        },
    )?;
    tui.set("scroll_reveal", reveal_fn)?;

    let positions_for_read = Arc::clone(&scroll_positions);
    let scroll_position_fn =
        lua.create_function(move |lua, key: String| -> mlua::Result<Table> {
            let map = lock(&positions_for_read);
            let snap = map.get(&key).copied().ok_or_else(|| {
                mlua::Error::runtime(format!(
                    "tui.scroll_position: no scrollable with key `{key}` found in the current tree"
                ))
            })?;
            let t = lua.create_table()?;
            t.set("offset", snap.offset)?;
            t.set("max", snap.max)?;
            t.set("viewport_size", snap.viewport_size)?;
            t.set("inner_width", snap.inner_width)?;
            Ok(t)
        })?;
    tui.set("scroll_position", scroll_position_fn)?;

    // ── Virtual-scroll geometry API ─────────────────────────────────
    //
    // `tui.virtual_scroll_prepare(key, item_count, heights, gap)`
    //
    // Computes which items are visible given the current scroll position,
    // plus spacer heights for the regions above and below. The geometry
    // cache is incrementally maintained: appending entries (normal chat
    // flow) only computes the new tail; shrinking triggers a full
    // recompute. Returns `{ first, last, top_h, bot_h }` or `nil` if
    // the scrollable hasn't been laid out yet (first frame).

    let positions_for_vscroll = Arc::clone(&scroll_positions);
    let geo_for_vscroll = Arc::clone(&geo_caches);
    let virtual_scroll_prepare_fn = lua.create_function(
        move |lua,
              (key, item_count, heights_table, gap): (String, usize, Table, u16)|
              -> mlua::Result<Value> {
            // Read current scroll position; return nil if the scrollable
            // hasn't been mounted yet (first frame).
            let (scroll_y, viewport_h) = {
                let map = lock(&positions_for_vscroll);
                match map.get(&key) {
                    Some(snap) => (snap.offset as u32, snap.viewport_size as u32),
                    None => return Ok(Value::Nil),
                }
            };

            let gap32 = gap as u32;
            let mut caches = lock(&geo_for_vscroll);
            let gc = caches.entry(key).or_default();

            // Sync heights from Lua table into the cache. With eager
            // tui.measure() the Lua-side heights are exact, not
            // estimates — use them directly as the single source of
            // truth.
            gc.heights.resize(item_count, 0);
            gc.cumul.resize(item_count, 0);
            let mut any_changed = false;
            for i in 0..item_count {
                let h: u16 = heights_table.get((i + 1) as i64)?;
                if gc.heights[i] != h {
                    gc.heights[i] = h;
                    any_changed = true;
                }
            }
            if any_changed || gc.cumul.len() != item_count {
                for i in 0..item_count {
                    gc.cumul[i] = if i == 0 {
                        0
                    } else {
                        gc.cumul[i - 1] + gc.heights[i - 1] as u32 + gap32
                    };
                }
                if item_count > 0 {
                    let last = item_count - 1;
                    gc.total = gc.cumul[last] + gc.heights[last] as u32;
                } else {
                    gc.total = 0;
                }
            }

            if item_count == 0 {
                let t = lua.create_table()?;
                t.set("first", 1)?;
                t.set("last", 0)?;
                t.set("top_h", 0)?;
                t.set("bot_h", 0)?;
                return Ok(Value::Table(t));
            }

            // Binary search for the visible range with 2x viewport buffer.
            let buffer = viewport_h * 2;
            let vis_top = scroll_y.saturating_sub(buffer);
            let vis_bot = scroll_y + viewport_h + buffer;

            // First visible: first entry whose bottom edge >= vis_top.
            let first_vis = {
                let mut lo: usize = 0;
                let mut hi: usize = item_count.saturating_sub(1);
                while lo <= hi {
                    let mid = lo + (hi - lo) / 2;
                    let bot = gc.cumul[mid] + gc.heights[mid] as u32;
                    if bot < vis_top {
                        lo = mid + 1;
                    } else {
                        if mid == 0 {
                            break;
                        }
                        hi = mid - 1;
                    }
                }
                lo.min(item_count.saturating_sub(1))
            };

            // Last visible: last entry whose top edge <= vis_bot.
            let last_vis = {
                let mut lo: usize = first_vis;
                let mut hi: usize = item_count.saturating_sub(1);
                while lo <= hi {
                    let mid = lo + (hi - lo) / 2;
                    if gc.cumul[mid] <= vis_bot {
                        lo = mid + 1;
                    } else {
                        if mid == 0 {
                            break;
                        }
                        hi = mid - 1;
                    }
                }
                // hi is the answer, but lo-1 after the loop overshoots
                lo.saturating_sub(1).min(item_count.saturating_sub(1))
            };

            // Spacer heights. The Lua side always emits both spacer
            // widgets (even at height 0) so the column child count stays
            // stable. That adds two extra column gaps (spacer↔first,
            // last↔spacer) compared to gc.total's (item_count-1) gaps.
            // Subtract one gap from each spacer to compensate.
            let top_h = if first_vis > 0 {
                gc.cumul[first_vis].saturating_sub(gap32)
            } else {
                0
            };

            let bot_h = if last_vis < item_count - 1 {
                let after_last = gc.cumul[last_vis] + gc.heights[last_vis] as u32 + gap32;
                gc.total.saturating_sub(after_last).saturating_sub(gap32)
            } else {
                0
            };

            // Return 1-indexed for Lua.
            let t = lua.create_table()?;
            t.set("first", first_vis as u64 + 1)?;
            t.set("last", last_vis as u64 + 1)?;
            t.set("top_h", top_h)?;
            t.set("bot_h", bot_h)?;
            // Total virtual height for the scrollable to use as
            // content_height. gc.total accounts for all item heights
            // plus (item_count-1) inter-item gaps. The spacer gap
            // compensation (each spacer subtracts one gap) means the
            // column's rendered total equals gc.total exactly.
            t.set("total_h", gc.total)?;
            Ok(Value::Table(t))
        },
    )?;
    tui.set("virtual_scroll_prepare", virtual_scroll_prepare_fn)?;

    let geo_for_invalidate = Arc::clone(&geo_caches);
    let virtual_scroll_invalidate_fn =
        lua.create_function(move |_lua, key: String| -> mlua::Result<()> {
            let mut caches = lock(&geo_for_invalidate);
            if let Some(gc) = caches.get_mut(&key) {
                gc.heights.clear();
                gc.cumul.clear();
                gc.total = 0;
            }
            Ok(())
        })?;
    tui.set("virtual_scroll_invalidate", virtual_scroll_invalidate_fn)?;

    // ── Clock query ──────────────────────────────────────────────────
    //
    // `tui.now_ms()` returns the engine's current frame-clock in
    // milliseconds. The engine writes the value before every dispatch
    // and render, so the number Lua reads is the same monotonic clock
    // the animation sampler uses — including any synthetic offset tests
    // install via `Engine::advance_time`. Composition that needs to
    // stamp a "completed at" or check "is X still within its linger
    // window" should use this rather than a Lua-side `os.time()` so
    // timestamps remain comparable across the dispatch / view boundary
    // and tests stay deterministic.
    let now_for_lua = Arc::clone(&now_ms);
    let now_ms_fn = lua.create_function(move |_, ()| -> mlua::Result<u64> {
        Ok(now_for_lua.load(Ordering::Relaxed))
    })?;
    tui.set("now_ms", now_ms_fn)?;

    // ── NCP egress ───────────────────────────────────────────────────
    //
    // Two equivalent surfaces:
    //   tui.emit(body)
    //   tui.send_to(target, body)
    // Both push a `SideEffect::Emit` onto the shared queue; the engine
    // drains the queue after every dispatch and writes one
    // `PluginOutgoing::event(body)` per entry. `target` is a hint —
    // actual per-peer routing is the engine's broker / example agent NCP
    // transforms job.

    let queue_for_emit = Arc::clone(&emit_queue);
    let emit_fn = lua.create_function(move |lua, body: Value| -> mlua::Result<()> {
        let Value::Table(t) = body else {
            return Err(mlua::Error::runtime(
                "tui.emit: `body` must be a table with a `kind` field",
            ));
        };
        let body_json: JsonValue = lua.from_value(Value::Table(t))?;
        let JsonValue::Object(map) = body_json else {
            return Err(mlua::Error::runtime(
                "tui.emit: `body` must encode to a JSON object",
            ));
        };
        if !map.get("kind").is_some_and(JsonValue::is_string) {
            return Err(mlua::Error::runtime(
                "tui.emit: `body` must contain a string `kind` field",
            ));
        }
        lock(&queue_for_emit).push(SideEffect::Emit {
            target_hint: None,
            body: map,
        });
        Ok(())
    })?;
    tui.set("emit", emit_fn)?;

    crate::os_operations::install_os_operations(lua, &tui)?;

    let queue_for_send_to = Arc::clone(&emit_queue);
    let send_to_fn = lua.create_function(
        move |lua, (target, body): (String, Value)| -> mlua::Result<()> {
            let Value::Table(t) = body else {
                return Err(mlua::Error::runtime(
                    "tui.send_to: `body` must be a table with a `kind` field",
                ));
            };
            let body_json: JsonValue = lua.from_value(Value::Table(t))?;
            let JsonValue::Object(map) = body_json else {
                return Err(mlua::Error::runtime(
                    "tui.send_to: `body` must encode to a JSON object",
                ));
            };
            if !map.get("kind").is_some_and(JsonValue::is_string) {
                return Err(mlua::Error::runtime(
                    "tui.send_to: `body` must contain a string `kind` field",
                ));
            }
            lock(&queue_for_send_to).push(SideEffect::Emit {
                target_hint: Some(target),
                body: map,
            });
            Ok(())
        },
    )?;
    tui.set("send_to", send_to_fn)?;

    // ── Layout measurement ────────────────────────────────────────────
    //
    // `tui.measure(desc_table, max_width) → height`
    //
    // Eagerly measures a widget description by building a temporary
    // instance tree and running the layout pass with loose constraints.
    // Returns the measured height as a Lua integer. The temporary tree
    // is dropped immediately — no side effects on the real render tree.

    let measure_fn = lua.create_function(
        |_lua, (desc_table, max_width): (Table, u16)| -> mlua::Result<u16> {
            let desc = from_lua_table(&desc_table).map_err(|e| {
                mlua::Error::runtime(format!("tui.measure: invalid description: {e}"))
            })?;
            let mut summary = crate::reconciler::ReconcileSummary::default();
            let mut inst = crate::reconciler::mount_subtree(desc, 0, &mut summary);
            let constraints = crate::layout::Constraints {
                min_width: 0,
                max_width,
                min_height: 0,
                max_height: u16::MAX,
            };
            let size = crate::layout::layout(&mut inst, constraints);
            Ok(size.height)
        },
    )?;
    tui.set("measure", measure_fn)?;

    // ── Terminal dimensions ─────────────────────────────────────────
    //
    // `tui.dimensions() → { width, height }`
    //
    // Returns the current terminal size. The engine writes updated
    // values on init and after each resize.

    let tw_for_dims = Arc::clone(&term_width);
    let th_for_dims = Arc::clone(&term_height);
    let dimensions_fn = lua.create_function(move |lua, ()| -> mlua::Result<Table> {
        let t = lua.create_table()?;
        t.set("width", tw_for_dims.load(Ordering::Relaxed))?;
        t.set("height", th_for_dims.load(Ordering::Relaxed))?;
        Ok(t)
    })?;
    tui.set("dimensions", dimensions_fn)?;

    // tui.start { initial_state, view, update }
    let started_for_start = Arc::clone(&started);
    let start_fn = lua.create_function(move |lua, args: Table| {
        if lock(&started_for_start).view_key.is_some() {
            return Err(mlua::Error::runtime(
                "tui.start: already called; only one root is supported",
            ));
        }
        let initial_state: Value = args.get("initial_state")?;
        let view: mlua::Function = args.get("view").map_err(|_| {
            mlua::Error::runtime("tui.start: `view` is required and must be a function")
        })?;
        let update: mlua::Function = args.get("update").map_err(|_| {
            mlua::Error::runtime("tui.start: `update` is required and must be a function")
        })?;

        let on_link: Option<mlua::Function> = args.get("on_link")?;
        let on_link_key = on_link
            .map(|callback| lua.create_registry_value(callback))
            .transpose()?;
        let state_key = lua.create_registry_value(initial_state)?;
        let view_key = lua.create_registry_value(view)?;
        let update_key = lua.create_registry_value(update)?;

        let mut s = lock(&started_for_start);
        s.state_key = Some(state_key);
        s.view_key = Some(view_key);
        s.update_key = Some(update_key);
        s.on_link_key = on_link_key;
        Ok(())
    })?;
    tui.set("start", start_fn)?;

    lua.globals().set("tui", tui)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host_with(src: &str) -> LuaHost {
        let host = LuaHost::new().expect("host");
        host.load_source("test", src).expect("load");
        host
    }

    #[test]
    fn tui_start_registers_handlers() {
        let host = host_with(
            r#"
            tui.start {
                initial_state = { count = 0 },
                view = function(s) return tui.text { content = "n=" .. tostring(s.count) } end,
                update = function(_, s) return s, {} end,
            }
        "#,
        );
        assert!(host.started());
    }

    #[test]
    fn render_view_returns_text_description() {
        let host = host_with(
            r#"
            tui.start {
                initial_state = { msg = "hello" },
                view = function(s) return tui.text { content = s.msg } end,
                update = function(_, s) return s, {} end,
            }
        "#,
        );
        let d = host.render_view().expect("render");
        match d {
            WidgetDescription::Text { content, .. } => assert_eq!(content, "hello"),
            other => panic!("expected text, got {other:?}"),
        }
    }

    #[test]
    fn dispatch_updates_state_and_returns_no_effects() {
        let host = host_with(
            r#"
            tui.start {
                initial_state = { n = 0 },
                view = function(s) return tui.text { content = tostring(s.n) } end,
                update = function(msg, s)
                    if msg.kind == "key.space" then return { n = s.n + 1 }, {} end
                    return s, {}
                end,
            }
        "#,
        );
        let msg = host.lua().create_table().expect("tbl");
        msg.set("kind", "key.space").expect("set");
        let effects = host.dispatch(msg).expect("dispatch");
        assert!(effects.is_empty());

        let d = host.render_view().expect("render");
        match d {
            WidgetDescription::Text { content, .. } => assert_eq!(content, "1"),
            other => panic!("expected text, got {other:?}"),
        }
    }

    #[test]
    fn dispatch_honors_exit_effect() {
        let host = host_with(
            r#"
            tui.start {
                initial_state = {},
                view = function(_) return tui.text { content = "x" } end,
                update = function(_, s) return s, { { kind = "exit" } } end,
            }
        "#,
        );
        let msg = host.lua().create_table().expect("tbl");
        msg.set("kind", "key.q").expect("set");
        let effects = host.dispatch(msg).expect("dispatch");
        assert_eq!(effects, vec![SideEffect::Exit]);
    }

    #[test]
    fn unknown_effect_kind_warns_and_drops() {
        let host = host_with(
            r#"
            tui.start {
                initial_state = {},
                view = function(_) return tui.text { content = "x" } end,
                update = function(_, s) return s, { { kind = "totally-made-up-effect" } } end,
            }
        "#,
        );
        let msg = host.lua().create_table().expect("tbl");
        msg.set("kind", "key.x").expect("set");
        let effects = host.dispatch(msg).expect("dispatch");
        assert!(effects.is_empty());
    }

    #[test]
    fn send_to_side_effect_is_parsed_into_emit() {
        let host = host_with(
            r#"
            tui.start {
                initial_state = {},
                view = function(_) return tui.text { content = "x" } end,
                update = function(_, s)
                    return s, {
                        { kind = "send_to", target = "ollama",
                          body  = { kind = "chat.input.submit", text = "hi" } },
                    }
                end,
            }
        "#,
        );
        let msg = host.lua().create_table().expect("tbl");
        msg.set("kind", "noop").expect("set");
        let effects = host.dispatch(msg).expect("dispatch");
        assert_eq!(effects.len(), 1);
        match &effects[0] {
            SideEffect::Emit { target_hint, body } => {
                assert_eq!(target_hint.as_deref(), Some("ollama"));
                assert_eq!(
                    body.get("kind").and_then(|v| v.as_str()),
                    Some("chat.input.submit")
                );
                assert_eq!(body.get("text").and_then(|v| v.as_str()), Some("hi"));
            }
            other => panic!("expected Emit, got {other:?}"),
        }
    }

    #[test]
    fn imperative_tui_emit_queues_for_engine_drain() {
        let host = LuaHost::new().expect("host");
        host.lua()
            .load(r#"tui.emit { kind = "x.test", n = 7 }"#)
            .exec()
            .expect("emit");
        let drained = host.take_emit_queue();
        assert_eq!(drained.len(), 1);
        match &drained[0] {
            SideEffect::Emit { target_hint, body } => {
                assert_eq!(*target_hint, None);
                assert_eq!(body.get("kind").and_then(|v| v.as_str()), Some("x.test"));
                assert_eq!(body.get("n").and_then(|v| v.as_i64()), Some(7));
            }
            other => panic!("expected Emit, got {other:?}"),
        }
        // Drain leaves the queue empty.
        assert!(host.take_emit_queue().is_empty());
    }

    #[test]
    fn body_to_msg_table_round_trips_nested_object() {
        let host = LuaHost::new().expect("host");
        let mut body = JsonMap::new();
        body.insert("kind".into(), JsonValue::String("chat.stream.delta".into()));
        body.insert("text".into(), JsonValue::String("hi".into()));
        let mut nested = JsonMap::new();
        nested.insert("a".into(), JsonValue::from(1));
        body.insert("nested".into(), JsonValue::Object(nested));
        let t = host.body_to_msg_table(&body).expect("convert");
        let kind: String = t.get("kind").expect("kind");
        assert_eq!(kind, "chat.stream.delta");
        let nested_t: Table = t.get("nested").expect("nested");
        let a: i64 = nested_t.get("a").expect("a");
        assert_eq!(a, 1);
    }

    #[test]
    fn double_start_errors() {
        let host = LuaHost::new().expect("host");
        let src = r#"
            tui.start {
                initial_state = {},
                view = function(_) return tui.text { content = "x" } end,
                update = function(_, s) return s, {} end,
            }
            tui.start {
                initial_state = {},
                view = function(_) return tui.text { content = "y" } end,
                update = function(_, s) return s, {} end,
            }
        "#;
        let err = host.load_source("t", src).unwrap_err();
        assert!(format!("{err}").contains("already called"));
    }

    #[test]
    fn missing_start_errors_on_render() {
        let host = LuaHost::new().expect("host");
        let err = host.render_view().unwrap_err();
        assert!(matches!(err, TuiError::NotStarted));
    }

    #[test]
    fn scroll_to_queues_command() {
        let host = LuaHost::new().expect("host");
        host.lua()
            .load(r#"tui.scroll_to("transcript", 5)"#)
            .exec()
            .expect("eval");
        let cmds = host.take_scroll_commands();
        assert_eq!(
            cmds,
            vec![ScrollCommand::To {
                key: "transcript".into(),
                offset: 5,
            }]
        );
        // Drain leaves the queue empty.
        assert!(host.take_scroll_commands().is_empty());
    }

    #[test]
    fn scroll_by_accepts_negative_delta() {
        let host = LuaHost::new().expect("host");
        host.lua()
            .load(r#"tui.scroll_by("k", -10)"#)
            .exec()
            .expect("eval");
        let cmds = host.take_scroll_commands();
        assert_eq!(
            cmds,
            vec![ScrollCommand::By {
                key: "k".into(),
                delta: -10,
            }]
        );
    }

    #[test]
    fn scroll_into_view_queues_command() {
        let host = LuaHost::new().expect("host");
        host.lua()
            .load(r#"tui.scroll_into_view("transcript")"#)
            .exec()
            .expect("eval");
        assert_eq!(
            host.take_scroll_commands(),
            vec![ScrollCommand::IntoView {
                key: "transcript".into()
            }]
        );
    }

    #[test]
    fn scroll_position_returns_snapshot_when_present() {
        let host = LuaHost::new().expect("host");
        let mut map = ScrollPositionMap::new();
        map.insert(
            "transcript".into(),
            ScrollPositionSnapshot {
                offset: 7,
                max: 30,
                viewport_size: 5,
                inner_width: 80,
            },
        );
        host.write_scroll_positions(map);
        let table: Table = host
            .lua()
            .load(r#"return tui.scroll_position("transcript")"#)
            .eval()
            .expect("eval");
        assert_eq!(table.get::<u16>("offset").unwrap(), 7);
        assert_eq!(table.get::<u16>("max").unwrap(), 30);
        assert_eq!(table.get::<u16>("viewport_size").unwrap(), 5);
    }

    #[test]
    fn scroll_position_errors_on_unknown_key() {
        let host = LuaHost::new().expect("host");
        let err = host
            .lua()
            .load(r#"return tui.scroll_position("missing")"#)
            .eval::<Table>()
            .unwrap_err();
        assert!(format!("{err}").contains("no scrollable with key `missing`"));
    }

    #[test]
    fn scroll_to_rejects_out_of_range_offset() {
        let host = LuaHost::new().expect("host");
        let err = host
            .lua()
            .load(r#"tui.scroll_to("k", 100000)"#)
            .exec()
            .unwrap_err();
        assert!(format!("{err}").contains("must be in 0..=65535"));
    }
}
