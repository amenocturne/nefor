//! The Lua state of a config: what it finds there, and its `init.lua`.

use std::path::Path;

use mlua::{Lua, LuaOptions, StdLib, Table};
use tokio::sync::mpsc;

use super::{
    bindings::{self, Callback},
    host::Host,
};
use crate::{engine_client::EngineClient, paths::DataDir};

/// Why a config did not run to its end.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("failed to read init.lua: {0}")]
    Unreadable(#[source] std::io::Error),
    /// The message says in which file and line.
    #[error("init.lua execution failed: {0}")]
    Raised(#[source] mlua::Error),
    /// Not a mistake of the config.
    #[error(transparent)]
    Lua(#[from] mlua::Error),
}

fn lua_for_trusted_config() -> Lua {
    // SAFETY: Exception to the no-unsafe-outside-tests rule: mlua requires
    // unsafe for `debug` and native module loading. We trust the config and
    // all code it loads to preserve mlua's registry and userdata invariants
    // and to follow the Lua C API. This state must not run untrusted code.
    unsafe { Lua::unsafe_new_with(StdLib::ALL, LuaOptions::default()) }
}

pub(super) fn new_lua(
    engine: EngineClient,
    data_dir: DataDir,
    argv: &[String],
    callbacks: mpsc::UnboundedSender<Callback>,
) -> mlua::Result<Lua> {
    let lua = lua_for_trusted_config();
    Host::install(&lua, engine);
    let nefor = lua.create_table()?;
    nefor.set("version", env!("NEFOR_VERSION"))?;
    let runtime = lua.create_table()?;
    runtime.set("argv", argv)?;
    nefor.set("runtime", runtime)?;
    bindings::bus::install(&lua, &nefor)?;
    bindings::engine::install(&lua, &nefor)?;
    bindings::spawn::install(&lua, &nefor)?;
    bindings::install_fs(&lua, &nefor, data_dir)?;
    bindings::install_json(&lua, &nefor)?;
    bindings::install_log(&lua, &nefor)?;
    bindings::install_process(&lua, &nefor, callbacks)?;
    lua.globals().set("nefor", nefor)?;
    Ok(lua)
}

pub(super) fn load_init(lua: &Lua, init: &Path) -> Result<(), ConfigError> {
    let source = std::fs::read(init).map_err(ConfigError::Unreadable)?;
    let folder = init
        .parent()
        .unwrap_or(Path::new("."))
        .canonicalize()
        .map_err(ConfigError::Unreadable)?;
    let folder = folder.to_string_lossy();
    // `require` looks beside init.lua before it looks anywhere else.
    let package: Table = lua.globals().get("package")?;
    let others: String = package.get("path")?;
    package.set(
        "path",
        format!("{folder}/?.lua;{folder}/?/init.lua;{others}"),
    )?;
    lua.globals().set("NEFOR_CONFIG_DIR", &*folder)?;
    lua.load(source)
        .set_name(format!("@{}", init.display()))
        .exec()
        .map_err(ConfigError::Raised)
}
