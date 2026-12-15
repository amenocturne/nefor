//! The canonical conversation as a live process peer: services MAG's
//! conversation requests and writes the resulting events to its stdin.
use crate::canonical_conversation::{handle, install};
use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Map, Value};

pub(crate) struct CanonicalConversation {
    pub(crate) lua: Lua,
    pub(crate) translator: &'static str,
    pub native_request: Option<Map<String, Value>>,
}

impl CanonicalConversation {
    pub(crate) fn new(translator: &'static str) -> Self {
        let lua = Lua::new();
        let nefor = lua.create_table().unwrap();
        let json = lua.create_table().unwrap();
        json.set(
            "encode",
            lua.create_function(|lua, value: LuaValue| {
                let value: Value = lua.from_value(value)?;
                serde_json::to_string(&value).map_err(mlua::Error::external)
            })
            .unwrap(),
        )
        .unwrap();
        json.set(
            "decode",
            lua.create_function(|lua, source: String| {
                let value: Value = serde_json::from_str(&source).map_err(mlua::Error::external)?;
                lua.to_value(&value)
            })
            .unwrap(),
        )
        .unwrap();
        json.set("null", lua.null()).unwrap();
        json.set(
            "mark_array",
            lua.create_function(|lua, value: Table| {
                value.set_metatable(Some(lua.array_metatable()));
                Ok(value)
            })
            .unwrap(),
        )
        .unwrap();
        json.set(
            "is_array",
            lua.create_function(|lua, value: Table| {
                Ok(value
                    .metatable()
                    .is_some_and(|meta| meta == lua.array_metatable()))
            })
            .unwrap(),
        )
        .unwrap();
        nefor.set("json", json).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        install(&lua);
        Self {
            lua,
            translator,
            native_request: None,
        }
    }

    pub(crate) async fn service(
        &mut self,
        body: &Map<String, Value>,
        stdin: &mut tokio::process::ChildStdin,
        forward: &mut impl FnMut(&Value) -> bool,
    ) {
        use tokio::io::AsyncWriteExt;
        let output = handle(&self.lua, body, self.translator);
        for event in output["events"].as_array().unwrap() {
            if !forward(event) {
                continue;
            }
            let line = nefor_protocol::Envelope::event(
                nefor_protocol::PluginName::new(event["from"].as_str().unwrap()).unwrap(),
                nefor_protocol::Timestamp::now(),
                event["body"].as_object().unwrap().clone(),
            )
            .to_line();
            stdin.write_all(line.as_bytes()).await.unwrap();
            stdin.write_all(b"\n").await.unwrap();
        }
        stdin.flush().await.unwrap();
        for request in output["delivered"].as_array().unwrap() {
            self.native_request = Some(request.as_object().unwrap().clone());
        }
    }
}
