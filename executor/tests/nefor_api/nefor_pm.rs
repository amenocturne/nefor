//! `plugins/nefor-pm`, with real programs and a Git repository on this machine.

use super::run_plain;

#[test]
fn gets_builds_and_updates_plugins() {
    let init = include_str!("../../../plugins/nefor-pm/tests/init.lua");
    let ended = run_plain(init, &[concat!(env!("CARGO_MANIFEST_DIR"), "/..")]);
    ended.executor.as_ref().unwrap();
    assert_eq!(ended.code, 0);
}
