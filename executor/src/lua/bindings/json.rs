//! `nefor.json` — Rust-backed JSON encode/decode bridged into Lua.
//!
//! JSON is on the hot path for every bus row, and with token-grain
//! `chat.stream.delta` events a pure-Lua codec (10–40× slower than serde_json
//! for the same workload) dominates step latency. This module exposes
//! serde_json through mlua's `serialize` feature.
//!
//! Surface:
//! - `nefor.json.encode(value) -> string | nil, err`
//! - `nefor.json.decode(string) -> value | nil, err`
//!
//! Invalid JSON and a value JSON cannot hold are errors to check, not raised.
//! JSON `null` decodes to a sentinel, so `nil` always means an error. The
//! MAG kernel and the mock plugin install the same contract in their VMs.

use mlua::{Lua, LuaSerdeExt, Table, Value};

/// Install `nefor.json.{encode, decode}` onto `nefor_tbl`.
pub fn install_json(lua: &Lua, nefor_tbl: &Table) -> mlua::Result<()> {
    let json = lua.create_table()?;

    let encode_fn = lua.create_function(|lua, value: Value| {
        Ok(lua
            .from_value::<serde_json::Value>(value)
            .map_err(|e| e.to_string())
            .and_then(|v| serde_json::to_string(&v).map_err(|e| e.to_string())))
    })?;
    json.set("encode", encode_fn)?;

    let decode_fn =
        lua.create_function(|lua, text: mlua::String| {
            match serde_json::from_slice::<serde_json::Value>(&text.as_bytes()) {
                Ok(v) => lua.to_value(&v).map(Ok),
                Err(e) => Ok(Err(e.to_string())),
            }
        })?;
    json.set("decode", decode_fn)?;

    // serde_json arrays carry mlua's private array metatable, including
    // empty arrays where Lua's length/key shape cannot distinguish `[]`
    // from `{}`. Expose that identity at the JSON boundary so protocol
    // validators never need an empty-table heuristic.
    let array_metatable = lua.array_metatable();
    let is_array_fn = lua.create_function(move |_, value: Value| {
        Ok(matches!(value, Value::Table(ref table)
            if table.metatable().is_some_and(|mt| mt.to_pointer() == array_metatable.to_pointer())))
    })?;
    json.set("is_array", is_array_fn)?;
    let array_metatable = lua.array_metatable();
    let mark_array_fn = lua.create_function(move |_, table: Table| {
        table.set_metatable(Some(array_metatable.clone()));
        Ok(table)
    })?;
    json.set("mark_array", mark_array_fn)?;

    nefor_tbl.set("json", json)?;
    Ok(())
}
