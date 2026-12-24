//! Lua-table conversion for `log_entry::LogEntry`.
//!
//! Each subscription receives a fresh table:
//!
//! ```lua
//! { ts = "<iso>", origin = "<name-or-step>", target = "<name>" | nil, payload = "<raw-line>" }
//! ```
//!
//! `origin` serializes exactly as the session log does on disk — a plain
//! plugin name for `Origin::Plugin`, or the literal string `"step"` for
//! `Origin::Step`. `target` is Lua `nil` when the entry had no directed
//! target (plugin-originated lines and broadcast step-sends).

use mlua::{Lua, Table, Value};

use crate::log_entry::{LogEntry, Origin};

/// Reuse the payload string across subscribers to the same entry.
pub fn log_entry_to_lua_table_with(
    lua: &Lua,
    e: &LogEntry,
    payload: mlua::String,
) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;
    tbl.set("ts", lua.create_string(&e.ts)?)?;
    let origin_str = match &e.origin {
        Origin::Plugin(name) => name.as_str().to_owned(),
        Origin::Step => "step".to_owned(),
    };
    tbl.set("origin", lua.create_string(&origin_str)?)?;
    match &e.target {
        Some(t) => tbl.set("target", lua.create_string(t.as_str())?)?,
        None => tbl.set("target", Value::Nil)?,
    }
    tbl.set("payload", payload)?;
    Ok(tbl)
}
