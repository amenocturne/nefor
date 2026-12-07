use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use nefor_tui::engine::Engine;
use serde_json::Value as JsonValue;

static TEST_DATA_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();

pub(crate) fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|candidate| {
            candidate
                .join("examples/nefor-agent/chat/init.lua")
                .is_file()
        })
        .expect("test manifest must be beneath the Nefor repository")
        .to_path_buf()
}

/// Process-wide fallback data home shared by every chat harness helper.
pub(crate) fn default_test_data_home() -> &'static Path {
    TEST_DATA_HOME
        .get_or_init(|| tempfile::tempdir().expect("create per-process test data home"))
        .path()
}

thread_local! {
    /// A data home chosen by the current test thread. Tests run in
    /// parallel, so a process-wide environment variable set by one test
    /// would also redirect the chats other tests load meanwhile.
    pub(crate) static THREAD_DATA_HOME: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn chat_lua_source() -> String {
    let data_home = THREAD_DATA_HOME
        .with(|home| home.borrow().clone())
        .unwrap_or_else(|| default_test_data_home().to_path_buf());
    let root = repository_root();
    let source = std::fs::read_to_string(root.join("examples/nefor-agent/chat/init.lua"))
        .expect("read canonical chat entry");
    format!(
        r#"
        local real_getenv = os.getenv
        local overrides = {{
          NEFOR_DATA_DIR = {data:?},
          NEFOR_EXAMPLE_CONFIG_DIR = {config:?},
          NEFOR_EXAMPLE_CHAT_DIR = {chat:?},
          NEFOR_TUI_LUA_DIR = {tui:?},
          NEFOR_DEFAULT_PROVIDER = "mock-plugin",
          NEFOR_DEFAULT_MODEL = "mock-model",
        }}
        os.getenv = function(name)
          if overrides[name] ~= nil then return overrides[name] end
          return real_getenv(name)
        end
        {source}
        "#,
        data = data_home.display().to_string(),
        config = root.join("examples/nefor-agent").display().to_string(),
        chat = root.join("examples/nefor-agent/chat").display().to_string(),
        tui = root.join("plugins/nefor-tui/lua").display().to_string(),
    )
}

pub(crate) fn load_chat_scenario(engine: &mut Engine) {
    engine.load_scenario(&chat_lua_source()).expect("load");
    let emits = engine.take_emit_queue();
    assert_eq!(
        emits.len(),
        1,
        "chat startup should emit readiness exactly once"
    );
    let (target_hint, body) = &emits[0];
    assert_eq!(target_hint, &None, "chat readiness is broadcast");
    assert_eq!(
        body.get("kind").and_then(JsonValue::as_str),
        Some("chat.surface.ready"),
        "chat startup should emit only its readiness signal"
    );
}
