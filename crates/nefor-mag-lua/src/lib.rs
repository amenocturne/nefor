//! Compiler-owned type operations for an explicitly selected Lua host.

use mlua::{Lua, LuaSerdeExt, Table, Value};
use serde_json::Value as JsonValue;

/// Compiler-owned semantic descriptor operations used by runtime defensive
/// checks. Lua may inspect declaration syntax, but graph compatibility and
/// product coverage have exactly one implementation: `ConcreteType`.
pub fn install_semantic_type(lua: &Lua, nefor_tbl: &Table) -> mlua::Result<()> {
    let semantic_type = lua.create_table()?;
    let id = lua.create_function(|lua, descriptor: Value| {
        let descriptor: JsonValue = lua.from_value(descriptor)?;
        let descriptor = mag::json::concrete_type_from_json(&descriptor)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        Ok(descriptor.stable_id().to_string())
    })?;
    semantic_type.set("id", id)?;

    let constructor = lua.create_function(|lua, (descriptor, name): (Value, String)| {
        let descriptor: JsonValue = lua.from_value(descriptor)?;
        let descriptor = mag::json::concrete_type_from_json(&descriptor)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        let mag::types::ConcreteType::Adt { constructors, .. } = &descriptor else {
            return Err(mlua::Error::runtime(
                "constructor lookup requires an ADT owner",
            ));
        };
        let payload = constructors
            .iter()
            .find(|candidate| candidate.name == name)
            .map(|candidate| &candidate.payload)
            .ok_or_else(|| {
                mlua::Error::runtime(format!("constructor {name:?} is not owned by this ADT"))
            })?;
        let result = serde_json::json!({
            "id": descriptor.constructor_id(&name)
                .map_err(|error| mlua::Error::runtime(error.to_string()))?
                .as_str(),
            "payload": mag::json::concrete_type_to_json(payload)
                .map_err(|error| mlua::Error::runtime(error.to_string()))?,
            "payload_id": payload.stable_id().as_str(),
        });
        lua.to_value(&result)
    })?;
    semantic_type.set("constructor", constructor)?;

    let validate_declarations = lua.create_function(|lua, declarations: Value| {
        let declarations: JsonValue = lua.from_value(declarations)?;
        let declarations = declarations
            .as_object()
            .ok_or_else(|| mlua::Error::runtime("semantic declarations must be an object"))?;
        for (id, descriptor) in declarations {
            let descriptor = mag::json::concrete_type_from_json(descriptor)
                .map_err(|error| mlua::Error::runtime(error.to_string()))?;
            let actual = descriptor.stable_id();
            if actual.as_str() != id {
                return Err(mlua::Error::runtime(format!(
                    "semantic declaration key {id} does not match descriptor identity {actual}"
                )));
            }
        }
        Ok(true)
    })?;
    semantic_type.set("validate_declarations", validate_declarations)?;

    let accepts = lua.create_function(|lua, (target, source): (Value, Value)| {
        let target: JsonValue = lua.from_value(target)?;
        let source: JsonValue = lua.from_value(source)?;
        let target = mag::json::concrete_type_from_json(&target)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        let source = mag::json::concrete_type_from_json(&source)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        Ok(target.accepts_edge_source(&source))
    })?;
    semantic_type.set("accepts", accepts)?;

    let validate_value = lua.create_function(|lua, (descriptor, value): (Value, Value)| {
        let descriptor: JsonValue = lua.from_value(descriptor)?;
        let descriptor = mag::json::concrete_type_from_json(&descriptor)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        let schema = mag::schema::TypeSchema::from_concrete(&descriptor)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        let value: JsonValue = lua.from_value(value)?;
        lua.to_value(&schema.validate_value(value))
    })?;
    semantic_type.set("validate_value", validate_value)?;

    let input_covered_by = lua.create_function(|lua, (target, sources): (Value, Value)| {
        let target: JsonValue = lua.from_value(target)?;
        let sources: JsonValue = lua.from_value(sources)?;
        let target = mag::json::concrete_type_from_json(&target)
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        let sources = sources
            .as_array()
            .ok_or_else(|| mlua::Error::runtime("semantic product sources must be a list"))?;
        let sources = sources
            .iter()
            .map(mag::json::concrete_type_from_json)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| mlua::Error::runtime(error.to_string()))?;
        Ok(target.input_is_covered_by(&sources))
    })?;
    semantic_type.set("input_covered_by", input_covered_by)?;
    nefor_tbl.set("semantic_type", semantic_type)?;
    Ok(())
}

/// Rust-owned strict JSON parsing plus MAG schema validation. Keeping parsing
/// and validation in one host call avoids Lua's empty-table array/object
/// ambiguity and ensures runtime acceptance uses the compiler's descriptor.
pub fn install_typed_json(lua: &Lua, nefor_tbl: &Table) -> mlua::Result<()> {
    let typed_json = lua.create_table()?;
    let validate = lua.create_function(|lua, (schema, source): (Value, String)| {
        let encoded: JsonValue = lua.from_value(schema)?;
        let schema: mag::schema::TypeSchema = serde_json::from_value(encoded)
            .map_err(|error| mlua::Error::runtime(format!("invalid MAG type schema: {error}")))?;
        let mut validation =
            serde_json::to_value(schema.validate_json(&source)).map_err(mlua::Error::external)?;
        if let Err(error) = serde_json::from_str::<JsonValue>(&source) {
            let line = source
                .lines()
                .nth(error.line().saturating_sub(1))
                .unwrap_or("");
            let mut start = error.column().saturating_sub(81).min(line.len());
            while !line.is_char_boundary(start) {
                start += 1;
            }
            let excerpt = line[start..].chars().take(240).collect::<String>();
            validation["error"] = serde_json::json!({
                "kind": "invalid_json", "code": "invalid_json",
                "message": error.to_string(), "line": error.line(), "column": error.column(),
                "excerpt": excerpt, "excerpt_start_column": start + 1,
            });
        }
        lua.to_value(&validation)
    })?;
    typed_json.set("validate", validate)?;
    typed_json.set(
        "schema",
        lua.create_function(|lua, schema: Value| {
            let encoded: JsonValue = lua.from_value(schema)?;
            let schema: mag::schema::TypeSchema =
                serde_json::from_value(encoded).map_err(|error| {
                    mlua::Error::runtime(format!("invalid MAG type schema: {error}"))
                })?;
            lua.to_value(&schema.to_json_schema())
        })?,
    )?;
    nefor_tbl.set("typed_json", typed_json)?;
    Ok(())
}
