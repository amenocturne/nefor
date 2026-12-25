//! The prompts this example ships must fit everyone who copies it.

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
fn shipped_role_prompts_contain_no_personal_references() {
    // Check the shipped sources directly, even if the assembler omits a fragment.
    for (source, text) in [
        (
            "prompt-sources/lead.md",
            include_str!("../prompt-sources/lead.md"),
        ),
        (
            "prompt-sources/worker.md",
            include_str!("../prompt-sources/worker.md"),
        ),
        (
            "prompt-sources/shared.md",
            include_str!("../prompt-sources/shared.md"),
        ),
    ] {
        assert_public_prompt(source, text);
    }

    let example = repo_root().join("examples/nefor-agent");
    let lua = Lua::new();
    let package: mlua::Table = lua.globals().get("package").expect("Lua package table");
    package
        .set(
            "path",
            format!(
                "{0}/?.lua;{1}/?.lua;{1}/?/init.lua",
                example.display(),
                lua_dir().display()
            ),
        )
        .expect("set example and shared Lua module paths");
    let load: mlua::Function = lua
        .load(
            r#"
            return function(root)
              return require("runtime.prompts").load(root, { result_bytes = 1000, round_bytes = 2000 })
            end
            "#,
        )
        .eval()
        .expect("load the example's prompt assembler");
    let prompts: mlua::Table = load
        .call(example.to_str().expect("UTF-8 example directory"))
        .expect("assemble the shipped prompts");
    for role in ["lead", "worker"] {
        let prompt: String = prompts.get(role).expect("assembled role prompt");
        assert_public_prompt(&format!("assembled {role} prompt"), &prompt);
    }
}
