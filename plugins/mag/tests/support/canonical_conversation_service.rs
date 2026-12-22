//! The canonical conversation as a live process peer: services MAG's
//! conversation requests and writes the resulting events to its stdin.
use crate::canonical_conversation::{handle, install};
use mlua::{Lua, LuaSerdeExt, Table};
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
        nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).unwrap();
        nefor
            .get::<Table>("json")
            .unwrap()
            .set("null", lua.null())
            .unwrap();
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
        if let Some(reply) = crate::canonical_conversation::nudges(&self.lua, body) {
            stdin.write_all(reply.to_string().as_bytes()).await.unwrap();
            stdin.write_all(b"\n").await.unwrap();
            stdin.flush().await.unwrap();
            return;
        }
        let output = handle(&self.lua, body, self.translator);
        for event in output["events"].as_array().unwrap() {
            if !forward(event) {
                continue;
            }
            let line =
                serde_json::json!({"from": event["from"], "body": event["body"]}).to_string();
            stdin.write_all(line.as_bytes()).await.unwrap();
            stdin.write_all(b"\n").await.unwrap();
        }
        stdin.flush().await.unwrap();
        for request in output["delivered"].as_array().unwrap() {
            self.native_request = Some(request.as_object().unwrap().clone());
        }
    }
}
