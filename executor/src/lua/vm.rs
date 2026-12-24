//! Lua VM lifecycle — bootstrap, init.lua loading, API installation.

use std::fs;
use std::path::{Path, PathBuf};

use mlua::{Lua, LuaOptions, StdLib, Table};

use crate::lua::error::LuaError;
use crate::lua::{bindings, callback_error};
use crate::paths::DataDir;

pub(crate) fn run_one_cooperative_task(
    lua: &Lua,
    tasks: &bindings::CooperativeTasks,
) -> mlua::Result<bool> {
    let task = tasks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .pop_front();
    let Some(task) = task else {
        return Ok(false);
    };
    let callback_result = lua.registry_value::<mlua::Function>(&task);
    let cleanup_result = lua.remove_registry_value(task);
    let callback = callback_result?;
    cleanup_result?;
    if let Err(error) = callback.call::<()>(()) {
        callback_error::raised(lua, "deferred task", &error);
    }
    Ok(true)
}

pub(super) fn install_runtime_options(
    lua: &Lua,
    nefor: &Table,
    args: &[String],
) -> mlua::Result<()> {
    let runtime = lua.create_table()?;
    runtime.set(
        "argv",
        lua.create_sequence_from(args.iter().map(String::as_str))?,
    )?;
    nefor.set("runtime", runtime)
}

/// Lets `require` find the files beside init.lua, before any others.
fn search_modules_in(lua: &Lua, folder: &str) -> mlua::Result<()> {
    let package: Table = lua.globals().get("package")?;
    let others: String = package.get("path")?;
    package.set(
        "path",
        format!("{folder}/?.lua;{folder}/?/init.lua;{others}"),
    )
}

pub(super) fn load_init_chunk(lua: &Lua, path: &Path) -> Result<(), LuaError> {
    let src = fs::read_to_string(path).map_err(LuaError::InitLuaRead)?;
    let path_buf = path.to_path_buf();
    let chunk_name = path.display().to_string();

    // Expose the config directory directly because the VM’s safe libraries omit `debug.getinfo`.
    if let Some(parent) = path.parent() {
        let resolved = fs::canonicalize(parent)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| parent.display().to_string());
        if let Err(e) = search_modules_in(lua, &resolved) {
            tracing::warn!("failed to let require find the config's modules: {e}");
        }
        if let Err(e) = lua.globals().set("NEFOR_CONFIG_DIR", resolved) {
            tracing::warn!("failed to set NEFOR_CONFIG_DIR: {e}");
        }
    }

    match lua.load(&src).set_name(chunk_name).exec() {
        Ok(()) => Ok(()),
        Err(source) => {
            let location = LuaError::location_from_mlua(&source, &path_buf);
            Err(LuaError::InitLuaExec { source, location })
        }
    }
}

/// Build the process-local bindings, without exposing a partial global to config.
/// The caller adds broker operations, process registration and callback bindings
/// before publishing this table.
pub(super) fn install_nefor_surface(
    lua: &Lua,
    data_dir: DataDir,
    engine_executable: impl Fn() -> std::io::Result<PathBuf> + Send + Sync + 'static,
) -> mlua::Result<Table> {
    let nefor = lua.create_table()?;
    nefor.set("version", env!("NEFOR_VERSION"))?;
    let engine = lua.create_table()?;
    bindings::engine::install_local_engine(lua, &engine, engine_executable)?;
    nefor.set("engine", engine)?;
    bindings::fs::install_fs(lua, &nefor, data_dir)?;
    bindings::install_json(lua, &nefor)?;
    bindings::install_log(lua, &nefor)?;
    Ok(nefor)
}

/// Configs and their native Lua modules are part of the trusted host.
pub(super) fn new_composition_lua() -> Lua {
    // SAFETY: this is the trusted composition VM, including C module loaders.
    unsafe { Lua::unsafe_new_with(StdLib::ALL, LuaOptions::default()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_options_preserve_literal_arguments_and_empty_lists() {
        let lua = Lua::new();
        let nefor = lua.create_table().unwrap();
        for args in [vec!["--literal".to_owned(), "a b".to_owned()], vec![]] {
            install_runtime_options(&lua, &nefor, &args).unwrap();
            let runtime: Table = nefor.get("runtime").unwrap();
            assert_eq!(runtime.get::<Vec<String>>("argv").unwrap(), args);
        }
    }

    #[test]
    fn a_config_can_require_the_files_beside_it() {
        let lua = new_composition_lua();
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("people")).unwrap();
        fs::write(dir.path().join("people/guest.lua"), "return 'a guest'").unwrap();
        let path = dir.path().join("init.lua");
        fs::write(&path, "seen = require('people.guest')").unwrap();
        load_init_chunk(&lua, &path).unwrap();
        assert_eq!(lua.globals().get::<String>("seen").unwrap(), "a guest");
    }

    #[test]
    fn load_init_sets_the_canonical_config_directory() {
        let lua = new_composition_lua();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("init.lua");
        assert!(matches!(
            load_init_chunk(&lua, &path),
            Err(LuaError::InitLuaRead(_))
        ));
        fs::write(&path, "seen = NEFOR_CONFIG_DIR").unwrap();
        load_init_chunk(&lua, &path).unwrap();
        assert_eq!(
            lua.globals().get::<String>("seen").unwrap(),
            dir.path().canonicalize().unwrap().to_string_lossy()
        );
    }

    #[test]
    fn load_init_reports_syntax_and_runtime_error_locations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("init.lua");
        for (source, line) in [
            ("local x = 1\nx =", 2),
            ("local x = 1\nundefined_func()", 2),
        ] {
            fs::write(&path, source).unwrap();
            let Err(LuaError::InitLuaExec {
                location: Some(location),
                ..
            }) = load_init_chunk(&new_composition_lua(), &path)
            else {
                panic!("missing init error location for {source}");
            };
            assert_eq!(location.file, path);
            assert_eq!(location.line, line);
        }
    }
}
