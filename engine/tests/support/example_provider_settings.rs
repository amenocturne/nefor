// Test-only adapter: evaluate the example's settings before it bootstraps packages or spawns actors.
pub fn declaration_chunk() -> String {
    let (settings, _) = include_str!("../../../examples/nefor-agent/init.lua")
        .split_once("\nlocal function stop_startup(")
        .expect("example provider settings must precede startup");
    format!("{settings}\nreturn configured_providers(require('config').active.enabled_providers)")
}
