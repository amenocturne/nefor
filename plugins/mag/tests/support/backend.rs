//! Which graph runtime a test drives: `NEFOR_MAG_BACKEND=rust` (the default)
//! or `lua` (the Lua kernel, while it remains for parity).

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Backend {
    Rust,
    Lua,
}

pub(crate) fn backend() -> Backend {
    match std::env::var("NEFOR_MAG_BACKEND").as_deref() {
        Err(_) | Ok("rust") => Backend::Rust,
        Ok("lua") => Backend::Lua,
        Ok(other) => panic!("NEFOR_MAG_BACKEND must be rust or lua, not {other:?}"),
    }
}

/// The plugin binary of the selected backend, as Cargo built it for this
/// test target.
#[allow(dead_code)]
pub(crate) fn binary() -> PathBuf {
    PathBuf::from(match backend() {
        Backend::Rust => env!("CARGO_BIN_EXE_mag-plugin"),
        Backend::Lua => env!("CARGO_BIN_EXE_mag-plugin-lua"),
    })
}

/// The plugin binary's name, for tests that run prepared binaries.
#[allow(dead_code)]
pub(crate) fn binary_name() -> &'static str {
    match backend() {
        Backend::Rust => "mag-plugin",
        Backend::Lua => "mag-plugin-lua",
    }
}

/// The Lua entry the selected backend loads: the work host for the Rust
/// runtime, the whole kernel for the Lua one.
pub(crate) fn entry() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("lua/mag-kernel")
        .join(entry_name())
}

pub(crate) fn entry_name() -> &'static str {
    match backend() {
        Backend::Rust => "work-host.lua",
        Backend::Lua => "init.lua",
    }
}
