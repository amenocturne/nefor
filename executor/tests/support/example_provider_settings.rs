// Test-only adapter: evaluate the example's settings before it bootstraps packages or spawns actors.
pub(crate) fn declaration_chunk() -> String {
    let (settings, _) = include_str!("../../../examples/nefor-agent/init.lua")
        .split_once("\nlocal function stop_startup(")
        .expect("example provider settings must precede startup");
    // The prefix reads the launch argv to detect package preparation.
    format!("nefor.runtime = nefor.runtime or {{ argv = {{}} }}\n{settings}\nlocal defaults = require('config.defaults'); return configured_providers(assert(require('config.preferences').resolve(defaults)), defaults.usage_ids)")
}
