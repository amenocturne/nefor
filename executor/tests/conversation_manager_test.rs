//! Domain and runtime tests for the canonical conversation manager.

use std::path::PathBuf;

use mlua::Lua;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

#[test]
fn conversation_manager_domain_laws() {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("create nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json binding");
    lua.globals().set("nefor", nefor).expect("set nefor global");

    let root = repo_root();
    let lua_root = root.join("lua").display().to_string();
    let example_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/nefor-agent");
    lua.load(format!(
        r#"package.path = table.concat({{
          "{example_root}/?.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")"#,
    ))
    .exec()
    .expect("set package.path");

    let test_path = root.join("tests/lua/conversation-manager/domain_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", test_path.display()));
    lua.load(&src)
        .set_name(test_path.display().to_string())
        .exec()
        .unwrap_or_else(|error| panic!("domain_test.lua failed:\n{error}"));
}

#[test]
fn conversation_manager_shared_service_contract() {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("create nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json binding");
    lua.globals().set("nefor", nefor).expect("set nefor global");

    let root = repo_root();
    let lua_root = root.join("lua").display().to_string();
    let example_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/nefor-agent");
    lua.load(format!(
        r#"package.path = table.concat({{
          "{example_root}/?.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")"#,
    ))
    .exec()
    .expect("set package.path");

    let test_path = root.join("tests/lua/conversation-manager/service_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", test_path.display()));
    lua.load(&src)
        .set_name(test_path.display().to_string())
        .exec()
        .unwrap_or_else(|error| panic!("service_test.lua failed:\n{error}"));
}

#[test]
fn conversation_manager_runtime_contract() {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("create nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json binding");
    lua.globals().set("nefor", nefor).expect("set nefor global");

    let root = repo_root();
    let lua_root = root.join("lua").display().to_string();
    let example_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/nefor-agent");
    lua.load(format!(
        r#"package.path = table.concat({{
          "{example_root}/?.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")"#,
    ))
    .exec()
    .expect("set package.path");

    let test_path = root.join("tests/lua/conversation-manager/runtime_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", test_path.display()));
    lua.load(&src)
        .set_name(test_path.display().to_string())
        .exec()
        .unwrap_or_else(|error| panic!("runtime_test.lua failed:\n{error}"));
}

#[test]
fn conversation_manager_compaction_contract() {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("create nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json binding");
    lua.globals().set("nefor", nefor).expect("set nefor global");

    let root = repo_root();
    let lua_root = root.join("lua").display().to_string();
    let example_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/nefor-agent");
    let plugins = root.join("plugins");
    let chatgpt = plugins.join("chatgpt-provider/lua");
    let openai = plugins.join("openai-provider/lua");
    lua.load(format!(
        r#"package.path = table.concat({{
          "{example_root}/?.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          "{chatgpt}/?/init.lua",
          "{openai}/?/init.lua",
          package.path,
        }}, ";")"#,
        chatgpt = chatgpt.display(),
        openai = openai.display(),
    ))
    .exec()
    .expect("set package.path");

    let test_path = root.join("tests/lua/conversation-manager/compaction_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", test_path.display()));
    lua.load(&src)
        .set_name(test_path.display().to_string())
        .call::<()>(
            test_path
                .parent()
                .expect("fixture directory")
                .display()
                .to_string(),
        )
        .unwrap_or_else(|error| panic!("compaction_test.lua failed:\n{error}"));
}

#[test]
fn conversation_manager_async_wire_contract() {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("create nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json binding");
    lua.globals().set("nefor", nefor).expect("set nefor global");

    let root = repo_root();
    let lua_root = root.join("lua").display().to_string();
    let example_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/nefor-agent");
    lua.load(format!(
        r#"package.path = table.concat({{
          "{example_root}/?.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")"#,
    ))
    .exec()
    .expect("set package.path");

    let test_path = root.join("tests/lua/conversation-manager/async_wire_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", test_path.display()));
    lua.load(&src)
        .set_name(test_path.display().to_string())
        .exec()
        .unwrap_or_else(|error| panic!("async_wire_test.lua failed:\n{error}"));
}

#[test]
fn conversation_manager_provider_operation_contract() {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("create nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json binding");
    lua.globals().set("nefor", nefor).expect("set nefor global");

    let root = repo_root();
    let lua_root = root.join("lua").display().to_string();
    let example_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/nefor-agent");
    lua.load(format!(
        r#"package.path = table.concat({{
          "{example_root}/?.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")"#,
    ))
    .exec()
    .expect("set package.path");

    let test_path = root.join("tests/lua/conversation-manager/provider_operation_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", test_path.display()));
    lua.load(&src)
        .set_name(test_path.display().to_string())
        .exec()
        .unwrap_or_else(|error| panic!("provider_operation_test.lua failed:\n{error}"));
}

#[test]
fn conversation_manager_provider_history_contract() {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("create nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json binding");
    lua.globals().set("nefor", nefor).expect("set nefor global");

    let root = repo_root();
    let lua_root = root.join("lua").display().to_string();
    let example_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/nefor-agent");
    lua.load(format!(
        r#"package.path = table.concat({{
          "{example_root}/?.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")"#,
    ))
    .exec()
    .expect("set package.path");

    let test_path = root.join("tests/lua/conversation-manager/provider_history_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", test_path.display()));
    lua.load(&src)
        .set_name(test_path.display().to_string())
        .exec()
        .unwrap_or_else(|error| panic!("provider_history_test.lua failed:\n{error}"));
}

#[test]
fn conversation_manager_tool_result_lookup_contract() {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("create nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json binding");
    lua.globals().set("nefor", nefor).expect("set nefor global");

    let root = repo_root();
    let lua_root = root.join("lua").display().to_string();
    let example_root = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/nefor-agent");
    lua.load(format!(
        r#"package.path = table.concat({{
          "{example_root}/?.lua",
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")"#,
    ))
    .exec()
    .expect("set package.path");

    let test_path = root.join("tests/lua/conversation-manager/tool_result_lookup_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", test_path.display()));
    lua.load(&src)
        .set_name(test_path.display().to_string())
        .exec()
        .unwrap_or_else(|error| panic!("tool_result_lookup_test.lua failed:\n{error}"));
    lua.load(include_str!(
        "../../tests/lua/conversation-manager/tool_context_budget_test.lua"
    ))
    .set_name("tool_context_budget_test.lua")
    .exec()
    .unwrap_or_else(|error| panic!("tool_context_budget_test.lua failed:\n{error}"));
    for (name, source) in [
        (
            "tool_settlement_admission_test.lua",
            include_str!("../../tests/lua/conversation-manager/tool_settlement_admission_test.lua"),
        ),
        (
            "settlement_ingress_test.lua",
            include_str!("../../tests/lua/conversation-manager/settlement_ingress_test.lua"),
        ),
        (
            "private_inspector_transport_test.lua",
            include_str!(
                "../../tests/lua/conversation-manager/private_inspector_transport_test.lua"
            ),
        ),
    ] {
        lua.load(source)
            .set_name(name)
            .exec()
            .unwrap_or_else(|error| panic!("{name} failed:\n{error}"));
    }
}

fn image_producer_scenario(scenario: &str) {
    let lua = Lua::new();
    let nefor = lua.create_table().expect("create nefor table");
    nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).expect("install json binding");
    lua.globals().set("nefor", nefor).expect("set nefor global");
    lua.load(format!(
        r#"package.path = "{0}/?.lua;{0}/?/init.lua"
        package.searchers = {{ package.searchers[2] }}
        package.cpath = ''"#,
        repo_root().join("lua").display(),
    ))
    .exec()
    .expect("file-only loader");
    lua.load(include_str!(
        "../../tests/lua/conversation-manager/image_producer_test.lua"
    ))
    .set_name("image_producer_test.lua")
    .call::<()>(scenario)
    .unwrap_or_else(|error| panic!("image producer scenario {scenario} failed:\n{error}"));
}

#[test]
fn image_producer_live_handoff() {
    image_producer_scenario("live");
}

#[test]
fn image_producer_cold_import_and_seeded_reconstruction() {
    image_producer_scenario("seeded");
}

#[test]
fn image_producer_cold_fresh_append_can_reuse_pending_event_id() {
    image_producer_scenario("cold-fresh");
}

#[test]
fn image_producer_cold_late_outcome_cannot_settle_old_append() {
    image_producer_scenario("cold-late-outcome");
}

#[test]
fn image_producer_cold_unused_action_cannot_authorize_append() {
    image_producer_scenario("cold-unused-action");
}

#[test]
fn image_producer_cold_partial_action_does_not_contaminate_fresh_receipt() {
    image_producer_scenario("cold-partial-action");
}

#[test]
fn image_producer_cold_duplicate_append_identity_is_still_global() {
    image_producer_scenario("cold-duplicate-append");
}

#[test]
fn image_producer_cold_duplicate_unused_token_is_still_global() {
    image_producer_scenario("cold-duplicate-token");
}

#[test]
fn full_queries_reject_oversized_replies_without_blocking_small_queries() {
    use std::sync::{Arc, Mutex};

    use nefor_lua_executor::events::EventBus;
    use nefor_lua_executor::lua::LuaHost;
    use nefor_lua_executor::paths::DataDir;
    use nefor_protocol::spawn::PluginRegistry;
    use serde_json::Value;

    let root = repo_root();
    let scratch = root.join("tmp");
    std::fs::create_dir_all(&scratch).expect("create project tmp");
    let data = tempfile::tempdir_in(scratch).expect("create isolated engine data dir");
    let ops = Arc::new(RecordingOps::default());
    let host = LuaHost::new(
        Arc::new(EventBus::new()),
        Arc::new(Mutex::new(PluginRegistry::new())),
        ops.clone(),
        DataDir::new(data.path().to_path_buf()),
    )
    .expect("create engine LuaHost with real frame admission");
    let lua_root = root.join("lua").display().to_string();
    host.exec_str(
        "query-admission-path.lua",
        &format!(r#"package.path = "{lua_root}/?.lua;{lua_root}/?/init.lua;" .. package.path"#),
    )
    .expect("set package.path");
    host.exec_str(
        "query_admission_test.lua",
        include_str!("../../tests/lua/conversation-manager/query_admission_test.lua"),
    )
    .expect("queries settle without a raising send");

    let rows = ops.0.lock().expect("read admitted frames");
    let expected = [
        ("list-fits", "conversation.list"),
        ("get-first-fits", "conversation.snapshot"),
        ("get-second-fits", "conversation.snapshot"),
        ("list-too-large", "conversation.query.rejected"),
        ("after-list", "conversation.snapshot"),
        ("get-too-large", "conversation.query.rejected"),
        ("after-get", "conversation.snapshot"),
    ];
    assert_eq!(rows.len(), expected.len());
    for (payload, (request_id, kind)) in rows.iter().zip(expected) {
        let frame: Value = serde_json::from_str(payload).expect("admitted query reply");
        let body = &frame["body"];
        assert_eq!(body["request_id"], request_id);
        assert_eq!(body["kind"], kind, "reply to {request_id}");
        match kind {
            "conversation.query.rejected" => {
                assert!(payload.len() < 1024);
                assert_eq!(body["code"], "conversation_context_too_large");
                assert_eq!(
                    body["conversation_id"].as_str(),
                    (request_id == "get-too-large").then_some("first")
                );
            }
            "conversation.list" => assert_eq!(body["conversations"].as_array().unwrap().len(), 3),
            _ => {
                let (id, text_len) = match request_id {
                    "get-first-fits" => ("first", 3 * 1024 * 1024),
                    "get-second-fits" => ("second", 3 * 1024 * 1024),
                    _ => ("small", "still available".len()),
                };
                assert_eq!(body["found"], true);
                assert_eq!(body["projection"]["id"], id);
                assert_eq!(
                    body["projection"]["messages"][0]["text"]
                        .as_str()
                        .unwrap()
                        .len(),
                    text_len
                );
            }
        }
    }
}

#[test]
fn inspection_availability_uses_native_filesystem_without_changing_canonical_preview() {
    use nefor_lua_executor::events::EventBus;
    use nefor_lua_executor::lua::LuaHost;
    use nefor_lua_executor::paths::DataDir;
    use nefor_protocol::spawn::PluginRegistry;
    use std::sync::{Arc, Mutex};

    let data = tempfile::TempDir::new().expect("isolated engine data");
    let host = LuaHost::new(
        Arc::new(EventBus::new()),
        Arc::new(Mutex::new(PluginRegistry::new())),
        Arc::new(RecordingOps::default()),
        DataDir::new(data.path().to_path_buf()),
    )
    .expect("create engine Lua host with native fs");
    let lua_root = repo_root().join("lua");
    host.exec_str(
        "inspection-native-path.lua",
        &format!(
            "package.path = \"{0}/?.lua;{0}/?/init.lua\"; package.searchers = {{ package.searchers[2] }}; package.cpath = ''",
            lua_root.display(),
        ),
    )
    .expect("use file-only loader");
    host.exec_str(
        "inspection_native_artifact_test.lua",
        include_str!("../../tests/lua/conversation-manager/inspection_native_artifact_test.lua"),
    )
    .expect("native fs probe must change the indicator, not replayed provider text");
}

#[derive(Default)]
struct RecordingOps(std::sync::Mutex<Vec<String>>);

impl nefor_lua_executor::lua::bindings::EngineOps for RecordingOps {
    fn send(
        &self,
        _target: nefor_lua_executor::lua::bindings::SendTarget,
        payload: String,
    ) -> Result<usize, nefor_protocol::frame::AdmissionError> {
        let payload = nefor_protocol::frame::admit_frame(payload)?;
        let mut rows = self.0.lock().unwrap();
        rows.push(payload);
        Ok(rows.len())
    }

    fn plugins(&self) -> Vec<nefor_protocol::PluginName> {
        Vec::new()
    }
}
