# Offline flow checks

Run all flows with `just check flows`, or name a subset, e.g.
`just check flows F-plain-turn F-sessions`. The runner does not build, install,
or download dependencies. Prepare these beforehand:

- The checkout's debug binaries (`cargo build --workspace --locked`; add
  `--offline` if Cargo's cache is ready). `CARGO_TARGET_DIR` can select a
  different build directory.
- A local `da` executable at `NEFOR_TEST_DA_BINARY`, plus Bun, Bash, and Git on
  `PATH`. TUI flows also need the environment's `tui-driver` on `PATH`.

Each frontend gets its own disposable workspace, HOME, sessions, data, and
TMPDIR, so the runner runs several at the same time (`parallelFrontends` in
`run.ts`). It prints a frontend's output when that frontend ends; until then it
is in `<frontend>/output.log` under the run's temp directory. The longest
scenario sets how long a group takes: put independent checks in a scenario of
their own instead of adding to a long one. Only the local classifier and mock provider are configured. Failures
retain logs and driver artifacts under `tmp/check-flows.*`; a successful run
removes its temp directories.

### Stock lead cache

These exact frontends share a read-only staged example config and classifier
link. The numbers are expected engine openings per journal, not turn counts:

| Scenario | Frontend | Openings per journal |
| --- | --- | --- |
| `F-plain-turn` | TUI and headless | 1 each |
| `F-compaction` | TUI | 1 |
| `F-tools`, `F-tools/settlement-inspector` | TUI | 1 each |
| `F-busy-and-cancel/slash-stop`, `F-busy-and-cancel/sidebar-stop` | TUI | 1 each |
| `F-sessions` | headless | 2 in the resumed journal, 1 in the separate fresh journal |
| `F-sessions/large-history` | headless | 4 in one journal |
| `F-startup` | TUI | 2 in one journal |

When a pack invocation selects any of them, one stock `F-plain-turn` mock CLI
turn builds the lead from an empty cache with throwaway writable roots. Each
selected frontend starts with its own read-only copy of that cache, not the
setup turn's data or journal. No provider, gate, or tool results are copied.
The runner hard-links the debug binaries once at the start and runs every
scenario from those links, so a Cargo build that re-links them mid-run cannot
change the cache key's compiler identity. Keep the checkout runtime, classifier
target, and config paths unchanged for the whole run: identical contents at a
different project path are not an equivalent cache key.

In each completed opening, the runner pairs the original stock lead Build and
its `mag.loaded` reply by request ID between matching session start and end
rows. A saved reply in a replay frame is not evidence for the new engine.
The setup must report `MISS`; every opted-in opening must report `HIT` for
that artifact hash, with zero publication and an unchanged cache copy. The
headless `F-status-and-errors` error turn still starts empty and must report
`MISS`. Help, rejected startup, and replay checks that expect no new work are
not compiler-miss witnesses. These checks are in addition to the unchanged
scenario assertions, routes, and deadlines.

Opt-in does not propagate to siblings or to other frontends of the same flow.
In particular, supervised session-switching and host teardown have a different
launch and lifecycle contract, and in-flight-tool cancellation installs an
actor callback. Keep those, mutable init/classifier/local-pref fixtures,
custom loader paths, and authored-workflow cases on their own config and
initially empty cache. MAG acceptance is separate: its distinct authoring
projects, explicit `mag.load` paths, and MISS/HIT checks do not use this seed.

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
  A fixture whose mock lead needs a workflow's result calls `flow_lead_may_await`
  (also from `assertions.sh`) before starting Nefor, so the mock can call
  `mag-await` when a slow run answers `mag-apply` with an acknowledgment.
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
Prepare the pinned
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
run_example exec --one-shot --permission-mode auto 'count to 3'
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

To check startup order, set `NEFOR_FLOW_GATE_FIRST=1`. The fixture moves the
gate to the front of the actor list; the same scenarios and assertions run,
including scenario tool overrides.
