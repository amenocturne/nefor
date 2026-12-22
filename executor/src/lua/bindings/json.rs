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

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Lua {
        let lua = Lua::new();
        let nefor = lua.create_table().unwrap();
        install_json(&lua, &nefor).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        lua
    }

    #[test]
    fn encode_object() {
        let lua = setup();
        let s: String = lua
            .load(r#"return nefor.json.encode({ a = 1, b = "x" })"#)
            .eval()
            .unwrap();
        // Field order is not guaranteed across runs; parse and compare.
        let parsed: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(parsed["a"], serde_json::json!(1));
        assert_eq!(parsed["b"], serde_json::json!("x"));
    }

    #[test]
    fn encode_array() {
        let lua = setup();
        let s: String = lua
            .load(r#"return nefor.json.encode({ 1, 2, 3 })"#)
            .eval()
            .unwrap();
        assert_eq!(s, "[1,2,3]");
    }

    #[test]
    fn decode_object_roundtrips() {
        let lua = setup();
        let ok: bool = lua
            .load(
                r#"
                local v = nefor.json.decode('{"a":1,"b":"x","c":[1,2,3]}')
                return v.a == 1 and v.b == "x"
                  and v.c[1] == 1 and v.c[2] == 2 and v.c[3] == 3
                "#,
            )
            .eval()
            .unwrap();
        assert!(ok);
    }

    #[test]
    fn roundtrip_preserves_shape() {
        let lua = setup();
        let ok: bool = lua
            .load(
                r#"
                local original = { a = 1, b = "x", c = { 1, 2, 3 } }
                local s = nefor.json.encode(original)
                local v = nefor.json.decode(s)
                return v.a == 1 and v.b == "x"
                  and v.c[1] == 1 and v.c[2] == 2 and v.c[3] == 3
                "#,
            )
            .eval()
            .unwrap();
        assert!(ok);
    }

    #[test]
    fn decoded_empty_array_and_object_keep_distinct_identity() {
        let lua = setup();
        let ok: bool = lua
            .load(
                r#"
                local array = nefor.json.decode('[]')
                local object = nefor.json.decode('{}')
                return nefor.json.is_array(array)
                  and not nefor.json.is_array(object)
                  and #array == 0 and next(array) == nil
                  and #object == 0 and next(object) == nil
                "#,
            )
            .eval()
            .unwrap();
        assert!(ok);
    }

    #[test]
    fn failures_are_returned_beside_nil_and_null_is_a_value() {
        setup()
            .load(
                r##"
                local json = nefor.json
                for _, text in ipairs({ "{not valid", "", '"\255"' }) do
                  local value, err = json.decode(text)
                  assert(value == nil and type(err) == "string")
                end
                for _, value in ipairs({ print, { "\255" } }) do
                  local text, err = json.encode(value)
                  assert(text == nil and type(err) == "string")
                end
                assert(json.decode("null") ~= nil and json.decode("false") == false)
                assert(select("#", json.encode({})) == 1 and select("#", json.decode("[]")) == 1)
                "##,
            )
            .exec()
            .unwrap();
    }

    #[test]
    fn encode_nested_envelope() {
        let lua = setup();
        let s: String = lua
            .load(
                r#"
                return nefor.json.encode({
                  type = "event",
                  body = { kind = "chat.stream.delta", text = "hi" },
                })
                "#,
            )
            .eval()
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(parsed["type"], serde_json::json!("event"));
        assert_eq!(
            parsed["body"]["kind"],
            serde_json::json!("chat.stream.delta")
        );
        assert_eq!(parsed["body"]["text"], serde_json::json!("hi"));
    }
}
