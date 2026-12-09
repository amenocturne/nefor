#[path = "../src/graph/mod.rs"]
mod graph;

// The Lua kernel, loaded only to compare the Rust registry's exports with it.
#[allow(dead_code)]
mod error {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/error.rs"));
}

#[allow(dead_code)]
mod bridge {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/bridge.rs"));
}

#[allow(dead_code)]
mod kernel {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/kernel.rs"));
}

use std::path::PathBuf;

use serde_json::Value;

/// Identities the Lua kernel still registers but the shipped declarations
/// deliberately leave out.
const DROPPED: &[&str] = &["nefor.factory.sink"];

fn lua_kernel() -> kernel::LuaHost {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    kernel::LuaHost::load_kernel(
        &root.join("lua/mag-kernel/init.lua"),
        &[root.join("../../lua")],
        concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-data").to_owned(),
        None,
    )
    .expect("the Lua kernel loads")
}

fn bytes(value: &Value) -> String {
    serde_json::to_string(value).expect("serializable")
}

#[test]
fn contracts_match_the_lua_kernel_byte_for_byte() {
    let mut lua = lua_kernel().registry_contracts().expect("Lua contracts");
    lua.as_array_mut()
        .expect("contract list")
        .retain(|contract| !DROPPED.contains(&contract["identity"].as_str().unwrap_or_default()));
    let rust = graph::registry::Registry::shipped()
        .expect("shipped declarations register")
        .contracts();
    assert_eq!(bytes(&rust), bytes(&lua));
}

#[test]
fn approvals_match_the_lua_kernel_byte_for_byte() {
    let mut lua = lua_kernel().registry_approvals().expect("Lua approvals");
    for identity in DROPPED {
        lua.as_object_mut()
            .expect("approval map")
            .shift_remove(*identity);
    }
    let rust = graph::registry::Registry::shipped()
        .expect("shipped declarations register")
        .approvals();
    assert_eq!(bytes(&rust), bytes(&lua));
}
