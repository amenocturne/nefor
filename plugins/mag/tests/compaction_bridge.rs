//! When a conversation is compacted: the policy of each model in the snapshot of a run, and
//! what the conversation manager says to the requests for it.

#[path = "support/config_lua.rs"]
mod config_lua;

use std::path::Path;

const SNAPSHOT_KEEPS_THE_POLICIES: &str = r#"
local names = { "current", "fast", "deep" }
local source = { provider = "chatgpt", model = "gpt-test", compaction_policy = { kind = "Disabled" }, profiles = {} }
for _, name in ipairs(names) do
  source.profiles[name] = { provider = "chatgpt", model = "gpt-test",
    compaction_policy = { soft_percent = 60, step_percent = 10, hard_percent = 90 } }
end
local copy = assert(require("nefor.model_snapshot").copy(source))
assert(copy.compaction_policy.kind == "Disabled")
for _, name in ipairs(names) do
  local policy = copy.profiles[name].compaction_policy
  assert(policy.soft_percent == 60 and policy.step_percent == 10 and policy.hard_percent == 90)
  assert(policy ~= source.profiles[name].compaction_policy)
end
"#;

#[test]
fn a_snapshot_has_its_own_copy_of_each_models_policy() {
    let lua = config_lua::harness();
    lua.load(SNAPSHOT_KEEPS_THE_POLICIES).exec().unwrap();
}

#[test]
fn canonical_manager_async_wire_contract() {
    let test = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/lua/mag-kernel/compaction_async_wire_test.lua");
    let lua = config_lua::harness();
    lua.load(test).exec().expect("compaction contract");
}
