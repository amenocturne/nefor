mod bridge;
mod error;
mod graph;
mod graph_runtime;
mod kernel;
mod rust_runtime;
mod work_bridge;

include!("runtime.rs");

/// The Lua entry this binary loads: the work host the Rust runtime drives.
fn kernel_entry() -> &'static str {
    "work-host.lua"
}

fn load_runtime(
    entry: &Path,
    lua_trees: &[PathBuf],
    data_root: String,
    sessions_root: Option<String>,
) -> Result<Box<dyn GraphRuntime>, MagError> {
    Ok(Box::new(rust_runtime::RustRuntime::load(
        entry,
        lua_trees,
        data_root,
        sessions_root,
    )?))
}
