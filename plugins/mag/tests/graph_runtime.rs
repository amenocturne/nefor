#[path = "../src/graph/mod.rs"]
mod graph;

mod error {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/error.rs"));
}

mod bridge {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/bridge.rs"));
}

mod kernel {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/kernel.rs"));
}

#[path = "../src/work_bridge.rs"]
mod work_bridge;

#[path = "../src/graph_runtime.rs"]
mod graph_runtime;

#[path = "../src/rust_runtime.rs"]
mod rust_runtime;

#[path = "../src/lua_kernel.rs"]
mod lua_kernel;

#[path = "support/backend.rs"]
mod backend;

#[path = "support/runtimes.rs"]
mod runtimes;

use runtimes::{kernel_entry, load_runtime};

#[path = "support/canonical_conversation.rs"]
mod canonical_conversation;

#[path = "graph_runtime/parity.rs"]
mod parity;

// The runtime, for the artifact decoding the parity case shares with it.
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/runtime.rs"));

/// Identities the Lua kernel still registers but the shipped declarations
/// deliberately leave out.
const DROPPED: &[&str] = &["nefor.factory.sink"];

fn lua_kernel() -> lua_kernel::LuaHost {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    lua_kernel::LuaHost::load_kernel(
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
