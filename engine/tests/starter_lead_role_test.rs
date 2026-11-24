//! Contracts for loading role prompts and keeping the shipped example portable.

use std::path::PathBuf;

use mlua::Lua;

fn lua_dir() -> PathBuf {
    repo_root().join("lua")
}

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .to_path_buf()
}

fn set_package_path(lua: &Lua) -> mlua::Result<()> {
    let starter = repo_root().join("tests/lua/lead-workflow/fixtures");
    let starter_str = starter.display().to_string();
    let lua_root = lua_dir();
    let lua_root_str = lua_root.display().to_string();
    let script = format!(
        r#"
        ROLE_FIXTURE = "{starter}/../../tests/lua/lead-workflow/fixtures/prompts"
        package.path = table.concat({{
          "{lua_root}/?.lua",
          "{lua_root}/?/init.lua",
          package.path,
        }}, ";")
        "#,
        starter = starter_str,
        lua_root = lua_root_str,
    );
    lua.load(&script).exec()
}

#[test]
fn starter_lead_role_smoke() {
    let lua = Lua::new();
    set_package_path(&lua).expect("set package.path");

    let test_path = repo_root().join("tests/lua/lead-workflow/role_test.lua");
    let src = std::fs::read_to_string(&test_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", test_path.display()));

    if let Err(e) = lua
        .load(&src)
        .set_name(test_path.display().to_string())
        .exec()
    {
        panic!("lead_role_test.lua failed:\n{e}");
    }
}

fn personal_reference(text: &str) -> Option<&'static str> {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Keep the historical domain-neutrality checks without storing a personal username.
    // `Mirror` is a proper name here, not the ordinary verb `mirror`.
    if normalized.contains("Mirror") {
        return Some("Mirror");
    }
    let normalized = normalized.to_ascii_lowercase().replace('\\', "/");
    [
        "knowledge base",
        "obsidian",
        "agent-browser",
        "youtube",
        "/users/",
        "/home/",
        "/root/",
    ]
    .into_iter()
    .find(|marker| normalized.contains(marker))
}

fn assert_public_prompt(source: &str, text: &str) {
    if let Some(marker) = personal_reference(text) {
        panic!("{source} contains a personal prompt reference ({marker})");
    }
}

#[test]
fn public_prompt_guard_accepts_portable_guidance_and_rejects_personal_references() {
    assert_eq!(
        personal_reference("Mirror-style output is not required."),
        Some("Mirror")
    );
    for (text, marker) in [
        ("Consult the knowledge\nbase", "knowledge base"),
        ("Open Obsidian", "obsidian"),
        ("Use agent-browser", "agent-browser"),
        ("Search YouTube", "youtube"),
        ("Read `/Users/example-account/notes.md`", "/users/"),
        ("Read `/home/example-account/notes.md`", "/home/"),
        ("Read `/root/notes.md`", "/root/"),
        (r"Read `C:\Users\example-account\notes.md`", "/users/"),
    ] {
        assert_eq!(personal_reference(text), Some(marker));
    }
    assert_eq!(
        personal_reference("Use `./notes.md` or `$HOME/notes.md` to mirror the output."),
        None
    );
}

#[test]
fn shipped_role_prompts_contain_no_personal_references() {
    // Check the shipped sources directly, even if the assembler omits a fragment.
    for (source, text) in [
        (
            "prompt-sources/lead.md",
            include_str!("../../examples/nefor-agent/prompt-sources/lead.md"),
        ),
        (
            "prompt-sources/worker.md",
            include_str!("../../examples/nefor-agent/prompt-sources/worker.md"),
        ),
        (
            "prompt-sources/shared.md",
            include_str!("../../examples/nefor-agent/prompt-sources/shared.md"),
        ),
    ] {
        assert_public_prompt(source, text);
    }

    let starter = repo_root().join("examples/nefor-agent");
    let lua = Lua::new();
    let package: mlua::Table = lua.globals().get("package").expect("Lua package table");
    package
        .set(
            "path",
            format!(
                "{}/?.lua;{}/?/init.lua",
                starter.display(),
                lua_dir().display()
            ),
        )
        .expect("set example and shared Lua module paths");
    let load: mlua::Function = lua
        .load("return require('config.prompts').load")
        .eval()
        .expect("load the example's prompt assembler");
    let prompts: mlua::Table = load
        .call(starter.to_str().expect("UTF-8 example directory"))
        .expect("assemble the shipped prompts");
    for role in ["lead", "worker"] {
        let prompt: String = prompts.get(role).expect("assembled role prompt");
        assert_public_prompt(&format!("assembled {role} prompt"), &prompt);
    }
}
