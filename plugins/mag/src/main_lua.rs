// The Lua kernel, kept while the Rust runtime proves parity.
mod bridge;
// The Rust runtime's error variants are dead here.
#[allow(dead_code)]
mod error;
mod graph_runtime;
mod kernel;
mod lua_kernel;

include!("runtime.rs");

/// The Lua entry this binary loads: the whole Lua kernel.
fn kernel_entry() -> &'static str {
    "init.lua"
}

fn load_runtime(
    entry: &Path,
    lua_trees: &[PathBuf],
    data_root: String,
    sessions_root: Option<String>,
) -> Result<Box<dyn GraphRuntime>, MagError> {
    Ok(Box::new(lua_kernel::LuaHost::load_kernel(
        entry,
        lua_trees,
        data_root,
        sessions_root,
    )?))
}
