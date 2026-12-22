//! Stock nodes either dispatch to config actors or match the work host's
//! embedded declarations, never both.

// The runtime's modules compile in whole; this target uses little of them.
#![allow(dead_code)]

#[path = "../src/graph/mod.rs"]
mod graph;
#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;

mod error {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/error.rs"));
}

mod kernel {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/kernel.rs"));
}

#[path = "../src/work_bridge.rs"]
mod work_bridge;

#[path = "../src/rust_runtime.rs"]
mod rust_runtime;

use std::path::PathBuf;

use mlua::LuaSerdeExt;
use serde_json::Value;

/// Lua cannot tell an empty list from an empty map, so neither side's
/// spelling of an empty table counts.
fn normalized(value: Value) -> Value {
    match value {
        Value::Array(items) if items.is_empty() => Value::Object(serde_json::Map::new()),
        Value::Array(items) => Value::Array(items.into_iter().map(normalized).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, value)| (key, normalized(value)))
                .collect(),
        ),
        other => other,
    }
}

#[test]
fn work_host_factory_declarations_match_nodes_json() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let runtime = rust_runtime::RustRuntime::load(
        &manifest.join("lua/mag-kernel/work-host.lua"),
        &[manifest.join("../../lua")],
        concat!(env!("CARGO_TARGET_TMPDIR"), "/mag-data").to_owned(),
    )
    .expect("the work host loads");
    let lua = runtime.work_lua();
    let registered: mlua::Table = lua
        .load(
            "local out = {}
             for name, entry in pairs(require('shipped-registry').factories) do
               out[name] = entry.declaration
             end
             return out",
        )
        .eval()
        .expect("the shipped registry's declarations");

    let mut nodes: Vec<Value> = serde_json::from_str(include_str!(
        "../../../examples/nefor-agent/runtime/mag-nodes.json"
    ))
    .expect("mag-nodes.json parses");
    let test_nodes: Vec<Value> = serde_json::from_str(include_str!("fixtures/test-nodes.json"))
        .expect("test-nodes.json parses");
    nodes.extend(test_nodes);
    let registry = graph::registry::Registry::testing().expect("the declarations register");
    let mut external = std::collections::BTreeMap::new();
    let mut embedded = 0;
    for node in nodes {
        let name = node["name"].as_str().expect("named declaration").to_owned();
        let declaration: mlua::Value = registered.get(name.as_str()).expect("lookup");
        if let Some(send) = registry.send(&name) {
            assert!(declaration.is_nil(), "{name} also runs in the work host");
            external.insert(name, send);
            continue;
        }
        assert!(
            !declaration.is_nil(),
            "{name} is in mag-nodes.json but the work host does not register it"
        );
        let declaration: Value = lua.from_value(declaration).expect("plain declaration");
        assert_eq!(
            normalized(declaration),
            normalized(node),
            "{name}: the Lua declaration differs from mag-nodes.json"
        );
        embedded += 1;
    }
    assert_eq!(
        external,
        std::collections::BTreeMap::from([
            ("nudges".to_owned(), "graph.node.nudges"),
            (
                "completion-nudges".to_owned(),
                "graph.node.completion_nudges"
            ),
            ("retry-gate".to_owned(), "graph.node.retry_gate"),
            ("options".to_owned(), "graph.node.options"),
            ("model-prompt".to_owned(), "graph.node.model_prompt"),
            ("process-exec".to_owned(), "graph.node.process_exec"),
            ("shell-script".to_owned(), "graph.node.shell_script"),
            ("worktree-create".to_owned(), "graph.node.worktree_create"),
            ("worktree-open".to_owned(), "graph.node.worktree_open"),
            ("provider-round".to_owned(), "mag.provider_round"),
            ("model-turn".to_owned(), "mag.model_turn"),
        ])
    );
    let registered_count = registered.pairs::<String, mlua::Value>().count();
    assert_eq!(
        registered_count, embedded,
        "the work host registers factories mag-nodes.json does not declare"
    );
}
