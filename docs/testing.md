# How the tests run

`just test default` runs everything that needs no feature, and is what the
pre-push hook runs. `just test full` adds the Rust targets behind their package's
`full-tests` feature and the checks of the built program. Cargo.toml decides which
of the two a Rust target belongs to, so a new target needs no registration
anywhere. A test that isn't a Cargo target gets a recipe in `just/test.just`, and
is added to the `default` recipe there.

A test that starts the agent example or loads its files belongs to
`examples/nefor-agent/tests/`. The Rust ones there are targets of the executor's
package, whose Cargo.toml lists them by path. The release and `just install` leave
that folder out.

`tools/run-cargo-tests.ts` builds the Rust test programs once and runs them from
their package folders: several at a time in the default lane, one at a time in the
full lane, where some tests measure time. It prints each program's output when the
program ends, runs the rest after a failure, and names the failed ones at the end.
The recipes' `timeout` is the limit in seconds for one test program.

Tests never download anything. The full lane's example scenarios and the
classifier check run against the released `da` that `packages.lua` pins, so
`just test full` fetches that release once (checked against the pinned
checksum, cached under `~/.cache/nefor-test`) and exports it as
`NEFOR_TEST_REAL_DA`. A caller-provided `NEFOR_TEST_REAL_DA` is used as it is.

## Away from the terminal

A test that starts a screen can take over the terminal the tests were started
from, even with its input and output redirected: any program can open `/dev/tty`.
So the recipes start tests through `tools/run-isolated.ts` (`$test_guard` in the
recipes), and `run-cargo-tests.ts` starts each test program the same way:

- the command gets a session of its own, which has no terminal to open;
- past its time limit it is stopped, with a message that lists the processes that
  were still running, and the exit code is 124;
- whatever it left running in its session is stopped when it ends, and when the
  tests are stopped with Ctrl+C or a signal.

Time during which the machine sleeps doesn't count towards the limit. A process
that moves to a session of its own, such as the terminals `tui-driver` opens, is
its parent's to stop.

For a test command that has no recipe:

```sh
bun tools/run-isolated.ts --limit 600 cargo test -p nefor-tui
```

## Compaction consumer and process coverage

`compaction_bridge` is a default target. Its consumer regression parses the
root/profile snapshot shape through both Lua and Rust, compiles configuration
agents against the current public MAG modules, and constructs the real lazy LLM
factories with the asynchronous broker. `NEFOR_SOURCE_CONFIG` selects a source
configuration directory for paired acceptance; without it, the target uses canonical
profile nodes and a deterministic policy snapshot. Paired acceptance reads
only model-profile and MAG sources, not provider authentication, and neither
installs nor modifies configuration.

`compaction_process` is full-only. It runs separate engine, MAG, tool-gate and
native-mock processes with the shipped canonical manager and provider compositor.
Its retained traces cover delayed/out-of-order write receipts, notice delivery,
coalesced selves and gated siblings, hard/Disabled/unsupported/missing-capacity
outcomes, successful native evidence without later usage, structured and dynamic
workers, cancellation with late native results, and opening a saved session
without repeating earlier effects. The image-completion case checks that a large
tool image appears once in the canonical fact and that its completion and
settlement frames carry metadata only. The seeded-session case compacts a
conversation and continues it from its saved session. These process witnesses
complement the focused boundary/manager tests; an isolated synchronous facet
fixture is not evidence for that transport claim.

## Explicit local-package process fixtures

The CLI mock process tests copy the example config into retained project
`tmp/` directories and replace only the external classifier package with a local
test fixture. Providers, gate, tools, MAG, sessions and CLI still use their real
routed owners. Fixture observation does not perform settlement.

From the repository root, `just build headless` followed by
`just test executor agentic_cli_mock_e2e` runs just the headless CLI mock pack.

Before starting the TUI scenario clocks, the recipe installs the example agent's
external packages once into a private suite data directory through `nefor-pm`.
`examples/nefor-agent/config/packages.lua` owns the same release pins and
verification for both preparation and normal startup. Each scenario gets a copy
of the prepared package tree, while its sessions and other mutable
data remain isolated. Startup still resolves and verifies those packages; UI
readiness assertions do not include public-network transfer time. Preparation
requires network access unless an explicit local executable is selected.

The TUI scenario recipe accepts the optional `NEFOR_TEST_DA_BINARY` environment
variable for offline execution with an existing real classifier executable.
`tools/stage-tui-local-package.ts` stages an isolated config/package and adjusts
only copied scenario launch arguments. The executable is not a classifier stub;
permission-policy scenarios continue exercising its actual behavior. Without
this explicit test-only option, normal package resolution is unchanged. Neither
fixture edits the production example agent or its archive pin.

## Native terminal coverage

`just test tui-chat` exercises the native receiver, engine, and layout, along
with the shipped example frontend reducer and shared Lua widgets. These are
ordinary Cargo targets: the full lane still includes them, with no separate
Lua-in-terminal target. `just test tui-all` also runs the stock example through
real PTYs. `just check flows` covers the process contracts, including the
assertions on durable records and non-reexecution on reopen.

| Behavior | Witness |
| --- | --- |
| Editing, paste, submit, resize, generic mouse/link events, wheel and commanded scroll | Native terminal pump tests; engine input/layout tests cover the primitives. |
| Streaming while scrolled away; submit repins | Native keyed append plus explicit repin in the receiver; the stock model test requires the submit to issue the transcript scroll command. |
| Drag-to-copy after the anchor has scrolled off either edge | Native mouse input and encoded release; exact selected rows, stationary auto-scroll, and stopping at release. |
| Animation samples elapsed time and stops on the last frame | Native receiver/renderer clock test; animation units cover the sampler. |
| Mid-message `@` completion, subdirectory filtering, arrows, Tab, Escape, slash coexistence | Stock model with a deterministic filesystem listing. |
| Admission, switch/reopen, queued echo ownership, model selection correlation, result ordering | Executor frontend and chat transition tests. Session flows retain their independent process/recorded-history assertions. |
| Help, slash and permission feedback, session switch, and overflowing sidebar navigation | Stock TUI scenarios. |

Retired: the copied Rust/Lua host and its in-process engine/transport, the
frozen pre-extraction reducer and alternate Lua-terminal composition, and the
witness for the removed terminal stdin/stdout chat protocol. Counter
fixtures that assert Lua callback dispatch, embedded filesystem/global APIs,
height-cache/measurement and virtual-window internals, and snapshots coupled
to the old harness do not define native frontend contracts. Pure drawing,
input-state, and diff checks already exercised by native suites are not
repeated. The deleted chat suite was broader than its replacements: for
example, the native path does not here re-qualify all inspector and tool
presentation cases, all old popup hit tests, or the on-disk input history and
`@` file inlining edge cases. They are not inferred from passing model tests.
