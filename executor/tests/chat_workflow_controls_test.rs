//! Pure transition-law tests for reusable chat workflow controls.

use std::path::Path;

use mlua::Lua;

fn run_chat(with_json: bool, files: &[&str]) {
    let lua = Lua::new();
    if with_json {
        let nefor = lua.create_table().unwrap();
        nefor_lua_executor::lua::bindings::install_json(&lua, &nefor).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let lua_root = root.join("lua");
    let example_root = root.join("examples/nefor-agent");
    lua.load(format!(
        r#"package.path = "{}/?.lua;{}/?.lua;{}/?/init.lua;" .. package.path"#,
        example_root.display(),
        lua_root.display(),
        lua_root.display(),
    ))
    .exec()
    .expect("set package.path");

    for file in files {
        let path = root.join("tests/lua/chat").join(file);
        lua.load(path.as_path())
            .exec()
            .unwrap_or_else(|error| panic!("{file} failed:\n{error}"));
    }
}

#[test]
fn model_selection_correlation_laws() {
    run_chat(true, &["model_selection_test.lua"]);
}

#[test]
fn workflow_controls_transition_laws() {
    run_chat(false, &["workflow_controls_test.lua"]);
}

#[test]
fn exit_controls_transition_laws() {
    run_chat(false, &["exit_controls_test.lua"]);
}

#[test]
fn assistant_transcript_transition_laws() {
    run_chat(false, &["transcript_test.lua"]);
}

#[test]
fn queued_input_ownership_laws() {
    run_chat(false, &["queued_input_test.lua"]);
}

#[test]
fn context_bar_rendering_contract() {
    run_chat(true, &["context_bar_test.lua"]);
}

#[test]
fn context_usage_projection_contract() {
    run_chat(true, &["context_usage_test.lua"]);
}

#[test]
fn provider_quota_presentation_policy() {
    run_chat(true, &["quota_policy_test.lua"]);
}

#[test]
fn input_history_line_format_contract() {
    run_chat(true, &["input_history_codec_test.lua"]);
}

#[test]
fn session_preview_text_keeps_utf8_boundaries() {
    run_chat(true, &["preview_text_test.lua"]);
}

#[test]
fn usage_reset_display_contract() {
    run_chat(true, &["usage_test.lua"]);
}

#[test]
fn conversation_projection_surface_contract() {
    run_chat(true, &["conversation_projection_test.lua"]);
}

#[test]
fn semantic_projection_oracle_contract() {
    run_chat(
        true,
        &[
            "semantic_projection_oracle_test.lua",
            "tool_projection_reference_test.lua",
        ],
    );
}

#[test]
fn mag_runtime_projection_surface_contract() {
    run_chat(false, &["mag_runtime_projection_test.lua"]);
}
