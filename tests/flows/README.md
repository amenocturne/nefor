# Offline flow checks

Run all flows with `just check-flows`, or name a subset, e.g.
`just check-flows F-plain-turn F-sessions`. The runner does not build, install,
or download dependencies. Prepare these beforehand:

- The checkout's debug binaries (`cargo build --workspace --locked`; add
  `--offline` if Cargo's cache is ready). `CARGO_TARGET_DIR` can select a
  different build directory.
- A local `da` executable at `NEFOR_TEST_DA_BINARY`, plus Bun, Bash, and Git on
  `PATH`. TUI flows also need the environment's `tui-driver` on `PATH`.

Each frontend gets its own disposable workspace, HOME, sessions, data, and
TMPDIR. Only the local classifier and mock provider are configured. Failures
retain logs and driver artifacts under `tmp/check-flows.*`; a successful run
removes its temp directories.

### Stock lead cache

Only the base `F-plain-turn` TUI and headless cases share a read-only staged
example config and classifier link. When the run includes them, one stock
headless mock turn builds the lead first, with empty cache and throwaway
writable roots. Each case then starts with a separate read-only copy of that
cache, not the setup turn's data or session. Keep the prepared binaries,
checkout runtime, and classifier target unchanged for the whole run: identical
file contents in a different config directory are not an equivalent cache key.

The runner checks the actual session journal after each process exits: the
setup Build must report `MISS`, and each case must report `HIT` for the same
lead artifact, with no cache publication or change to its copy. The headless
`F-status-and-errors` case still starts empty and must report `MISS`. Run
`just check-flows F-plain-turn F-status-and-errors` to exercise both paths.
These are harness checks; the scenario assertions and deadlines are unchanged.

All other cases start with their own staged config and empty cache. Variants
never inherit eligibility, including the plain-turn pressure variants, which
wrap the staged init. Startup, sessions, and cancellation exercise startup
paths, lifecycle, replay or timing; approval and tools exercise policy or
fixture overrides; input-and-skills changes config location; workflows author
separate projects. Compaction, status/error, and other possible stock cases
remain cold in this initial allowlist. MAG acceptance stays separate: its
fresh authoring projects, explicit `mag.load` paths, and MISS/HIT tests cannot
use the stock lead seed.

## Writing a flow

Put runnable files under `tests/flows/<F-id>/`. An optional `provider.lua`
can script responses with `libs.mock-provider`; otherwise the shipped demo
mock answers. A TUI-only flow needs no headless script, and vice versa.
A flow can put a separate scenario in a named subdirectory, with its own
disposable workspace and example agent copy. Select it alone as `F-id/scenario`,
or select `F-id` to run the base scenario and its subdirectories. Assertions
in a subdirectory still use the parent flow’s statement IDs.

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

### What a flow may depend on

- User-visible contracts: keys, rendered text and ordering, CLI output,
  exit codes, and documented output files or locations.
- Documented flags and environment variables.
- Scripted mock inputs and responses, including fixture-owned synchronization
  that does not inspect runtime state.
- MAG source authored for a scenario, and pack setup such as disposable roots,
  prepared packages, and fixture files.

Do not send or assert on bus messages, inspect internal actor state, or depend
on private event/session schemas, actor IDs, runtime module paths, or compiled
MAG envelopes. Keep assertions on the visible behavior rather than how it was
implemented. Real providers, login, terminal colors, and behavior the mock
cannot produce need separate checks.

For multi-Esc gestures, put consecutive `type` steps with text
`"\\u001b[27u"` (one CSI-u Escape per step) after a bounded wait for the
relevant screen state. Wait for the outcome only after all presses. Do not
use screen idleness to separate keys inside the 600 ms gesture window. Do
not map an attempted triple press to a product assertion until its outcome
has been observed.

## Stock launcher hand checks (F-startup-01–03)

The automated pack supplies its own roots, so use the unmodified
`just run-example` launcher from the checkout for these three checks.
Prepare `target/lua-dependencies` first with
`just prepare-distribution-lua-dependencies`. Also prepare the pinned
classifier in the disposable HOME with the stock launcher's
`--prepare-packages`; that prerequisite may download the classifier and
is not part of the offline turn check. If the package is already prepared
in that same disposable HOME, skip the preparation line.

```sh
mkdir -p tmp
home=$(mktemp -d "$PWD/tmp/startup-home.XXXXXX")
run_example() {
    env -i PATH="$PATH" HOME="$home" \\
        CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \\
        CARGO_NET_OFFLINE=true just run-example "$@"
}
run_example --prepare-packages
run_example run --frontend cli --mode auto --prompt 'count to 3'
find "$home/.local/share/nefor-example/sessions" -name '*.jsonl' -size +0c -print
test -s "$home/.local/share/nefor-example/logs/nefor.log"
test ! -e "$home/.local/share/nefor"
```

1. **F-startup-01:** The turn exits 0 and prints `1, 2, 3` from the shipped
   default mock. Do not inject a provider, model, mock script, or credentials.
2. **F-startup-02:** The `find` command lists a nonempty session file under
   the example data root; the personal data root does not exist.
3. **F-startup-03:** The nonempty `logs/nefor.log` is under that same example
   data root.

Inspect the artifacts before removing the disposable HOME. Do not pass config,
data, session, or log overrides: this check is for the stock paths.

To check startup order, set `NEFOR_FLOW_GATE_FIRST=1`. This uses the example fixture hook without rewriting its source: the gate's hello is delivered before the pure Lua tool sources
register, and the two native tool-source processes are declared in reverse
order. The same scenarios and assertions run, including scenario tool overrides.
