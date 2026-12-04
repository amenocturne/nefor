use mag::json::{concrete_type_from_json, concrete_type_to_json};
use mag::schema::TypeSchema;
use mlua::{Lua, LuaSerdeExt};
use nefor_mag_lua::{install_semantic_type, install_typed_json};
use serde_json::json;

#[test]
fn plain_lua_uses_mag_type_identity_and_strict_json() -> mlua::Result<()> {
    let descriptor = concrete_type_from_json(&json!({"kind": "primitive", "name": "Int"})).unwrap();
    let schema = TypeSchema::from_concrete(&descriptor).unwrap();
    let lua = Lua::new();
    let nefor = lua.create_table()?;
    install_semantic_type(&lua, &nefor)?;
    install_typed_json(&lua, &nefor)?;
    lua.globals().set("nefor", nefor)?;
    lua.load(
        r#"
        local descriptor, schema, expected_id = ...
        local id = nefor.semantic_type.id(descriptor)
        assert(id == expected_id)
        assert(nefor.semantic_type.validate_declarations({[id] = descriptor}))
        assert(not pcall(nefor.semantic_type.validate_declarations, {wrong = descriptor}))

        local typed_json = nefor.typed_json
        assert(typed_json.schema(schema).type == 'integer')
        assert(typed_json.validate(schema, '42').ok)
        assert(not typed_json.validate(schema, '"42"').ok)
        local malformed = typed_json.validate(schema, '42 trailing')
        assert(not malformed.ok and malformed.error.code == 'invalid_json')
        "#,
    )
    .call::<()>((
        lua.to_value(&concrete_type_to_json(&descriptor).unwrap())?,
        lua.to_value(&schema)?,
        descriptor.stable_id().to_string(),
    ))
}
