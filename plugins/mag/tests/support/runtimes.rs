//! The in-process graph runtime of the selected backend (`backend.rs`).

use std::path::{Path, PathBuf};

use crate::backend::{backend, entry, entry_name, Backend};
use crate::error::MagError;
use crate::graph_runtime::GraphRuntime;

/// The entry `runtime.rs` resolves under `--lua-root`.
pub(crate) fn kernel_entry() -> &'static str {
    entry_name()
}

pub(crate) fn load_runtime(
    entry: &Path,
    lua_trees: &[PathBuf],
    data_root: String,
    sessions_root: Option<String>,
) -> Result<Box<dyn GraphRuntime>, MagError> {
    Ok(match backend() {
        Backend::Rust => Box::new(crate::rust_runtime::RustRuntime::load(
            entry,
            lua_trees,
            data_root,
            sessions_root,
        )?),
        Backend::Lua => Box::new(crate::lua_kernel::LuaHost::load_kernel(
            entry,
            lua_trees,
            data_root,
            sessions_root,
        )?),
    })
}

/// The shipped runtime of the selected backend, with the repository's Lua
/// tree.
#[allow(dead_code)]
pub(crate) fn shipped(data_root: String, sessions_root: Option<String>) -> Box<dyn GraphRuntime> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    load_runtime(
        &entry(),
        &[manifest.join("../../lua")],
        data_root,
        sessions_root,
    )
    .expect("the shipped graph runtime loads")
}
