# Offline flow checks

Run all flows with `just check-flows`, or name a subset, e.g.
`just check-flows F-plain-turn F-sessions`. The runner does not build, install,
or download dependencies. Prepare these beforehand:

- The checkout's debug binaries (`cargo build --workspace --locked`; add
  `--offline` if Cargo's cache is ready). `CARGO_TARGET_DIR` can select a
  different build directory.
- A native Lua dependency tree (`just prepare-distribution-lua-dependencies`),
  at `target/lua-dependencies` by default (under `CARGO_TARGET_DIR` if set).
  Set `NEFOR_LUA_DEPENDENCIES_ROOT` to use another prepared tree.
- A local `da` executable at `NEFOR_TEST_DA_BINARY`, plus Bun, Bash, and Git on
  `PATH`. TUI flows also need the environment's `tui-driver` on `PATH`.

Each frontend gets its own disposable workspace, HOME, sessions, data, and
copy of the tracked starter config. Only the local classifier and mock
provider are configured. Failures retain logs and driver artifacts under
`tmp/check-flows.*`; a successful run removes its temp directories.

## Writing a flow

Put runnable files under `tests/flows/<F-id>/`. An optional `provider.lua`
can script responses with `libs.mock-provider`; otherwise the shipped demo
mock answers. A TUI-only flow needs no headless script, and vice versa.

- `tui.json` is an ordinary `tui-driver` script. Use `command.cwd: "."`;
  the runner launches it from the workspace. Use the repository launcher
  (`["bash", "tests/tui/run-nefor-under-test.sh"]`) or invoke
  `"$NEFOR_FLOW_BIN"` through Bash for custom startup. Relative file assertion
  paths are workspace-relative. Beside the script, `tui-assertions.json`
  maps each assertion's **1-based** step number (e.g. `"4"`) to its exact
  flow-spec statement ID (e.g. `"F-plain-turn-03"`). Map text/regex waits and
  `assert_*` steps. Use `null` for setup, synchronization or harness checks
  that must pass but do not verify a spec statement; `wait_idle` and `wait_exit` need IDs only when checking
  product behavior rather than synchronizing the script.
- `headless.sh` runs with Bash from the workspace. Start with `set -euo pipefail`
  and `source "$NEFOR_FLOW_ASSERTIONS"`. Use `flow_assert F-id-NN command ...`
  for every product assertion (a shell function is also a valid command).
  A headless script that executes no named assertions fails the run.
- Both frontends receive absolute paths in `NEFOR_FLOW_BIN` (the actual Nefor
  executable), `NEFOR_FLOW_DIR` (scenario source), `NEFOR_FLOW_WORKSPACE`,
  `NEFOR_FLOW_DATA`, `NEFOR_FLOW_PROVIDER` (selected mock script), and
  `NEFOR_FLOW_ASSERTIONS`. Use the workspace for writable fixtures; do not
  mutate scenario sources. Classifier fixtures may replace the disposable
  symlink at `NEFOR_FLOW_DA_LINK` before the frontend starts.

Assert what users see: flags, keys, screen text, exit codes, and CLI output.
Do not assert on bus messages or runtime module paths. Real providers, login,
terminal colors, and behavior the mock cannot produce need separate checks.
