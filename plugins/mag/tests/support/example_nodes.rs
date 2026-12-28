//! The example config's part of a graph: the actors of its nodes and the agent side of a
//! provider, in one Lua state. The test plays the rest.
use mlua::{Function, Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub(crate) struct ExampleNodes {
    // Not every test looks into it.
    #[allow(dead_code)]
    pub(crate) lua: Lua,
    receive: Function,
}

impl ExampleNodes {
    /// `kind` is the provider: "openai" or "chatgpt" for a plugin with the output of its
    /// program left to the test, or "table" for a plain Lua client. `data` is the folder that
    /// `nefor.fs` writes to. `specs` are the tools that the gate has, with their owners.
    pub(crate) fn new(kind: &str, data: &Path, specs: &[Value]) -> Self {
        let lua = Lua::new();
        let nefor = lua.create_table().unwrap();
        nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).unwrap();
        nefor_lua_executor::lua::bindings::install_fs(
            &lua,
            &nefor,
            nefor_lua_executor::paths::DataDir::new(data.to_owned()),
        )
        .unwrap();
        nefor
            .get::<Table>("json")
            .unwrap()
            .set("null", lua.null())
            .unwrap();
        lua.globals().set("nefor", nefor).unwrap();

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let package: Table = lua.globals().get("package").unwrap();
        let mut path: String = package.get("path").unwrap();
        for lib in [
            "plugins/chatgpt/lua",
            "plugins/openai/lua",
            "plugins/mag/lua",
            "lua",
            "examples/nefor-agent",
        ] {
            let lib = root.join(lib);
            path = format!("{0}/?.lua;{0}/?/init.lua;{path}", lib.display());
        }
        package.set("path", path).unwrap();

        // The tests don't try the limit on the size of a message.
        let check_frame = lua
            .create_function(|_, _payload: String| Ok((Some(true), None::<Table>)))
            .unwrap();
        let log_error = lua
            .create_function(|_, (message, fields): (String, LuaValue)| {
                eprintln!("{message}: {fields:#?}");
                Ok(())
            })
            .unwrap();
        let receive = lua
            .load(include_str!(
                "../../../../examples/nefor-agent/tests/lua/nodes/example_nodes.lua"
            ))
            .call((check_frame, log_error, lua.to_value(specs).unwrap(), kind))
            .unwrap();
        Self { lua, receive }
    }

    /// Hand over a message of `source`: a line of the `mag` process, or anything from the
    /// bus. Returns what then happens, as the rows that example_nodes.lua describes.
    pub(crate) fn step(&self, source: &str, body: &Map<String, Value>) -> Vec<Value> {
        let rows: LuaValue = self
            .receive
            .call((source, self.lua.to_value(body).unwrap()))
            .unwrap();
        self.lua.from_value(rows).unwrap()
    }
}
