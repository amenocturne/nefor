# Verification lanes and prepared execution

`tools/test-lanes.json` and Cargo target metadata jointly own deterministic test
membership. Ordinary targets are in the default lane; targets requiring their
package's `full-tests` feature join the full lane. The lane checker rejects a
target that cannot be classified from those sources.

The default and full Rust lanes use one prepared-artifact boundary:

1. Cargo metadata identifies workspace targets, package working directories,
   and lane requirements.
2. One Cargo producer builds the selected ordinary test executables and every
   workspace runtime binary, emitting machine-readable artifact paths.
3. Stable doctests run through a separately labelled Cargo/rustdoc exception.
   Stable rustdoc cannot persist its executable artifacts for later direct
   execution.
4. The harness proves the producer inventory against metadata and writes a
   read-only manifest. It leaves the executables as the linker signed them: macOS
   checks a changed executable again before its next start, and parallel steps
   use the same files.
5. The harness executes the exact manifest test paths from their package working
   directories. Default runs several binaries concurrently under one lane
   deadline. Full runs them serially in manifest order. Each binary has its own
   watchdog, which streams and captures output, enforces the remaining lane
   deadline, and terminates process descendants. Full-lane serialized-package
   arguments come from the same lane registry.
   Failures are aggregated instead of stopping later executables.

Once the manifest is written, the harness itself starts only the prepared
watchdog and test executables. Full-lane operational checks that consume runtime
binaries reuse the prepared target directory and a Cargo metadata snapshot taken
before it; they must not add a Cargo freshness pass.

Each run preserves its immutable manifest, Cargo JSON, phase logs and
watchdog output beneath `tmp/prepared-tests/`. These artifacts are the
evidence boundary for inventory, phase timing, process kind, failures, and
timeouts.

Tests never download anything. The full lane's example scenarios and the
classifier check run against the released `da` that `packages.lua` pins, so
`just test full` fetches that release once (checked against the pinned
checksum, cached under `~/.cache/nefor-test`) and exports it as
`NEFOR_TEST_REAL_DA`. A caller-provided `NEFOR_TEST_REAL_DA` is used as it is.

## Controlling-terminal isolation

Piped stdio alone does not hide `/dev/tty`: direct TUI startup can still change
that terminal's foreground process group. The guarded Just recipes check both
stdio and `/dev/tty`. From a terminal they start a checked session; in an
already isolated environment they exec in place. `check default` invokes formatting and fast tests through a nested
Just process. Do not repeat those recipes on the same command line.
`check flows` and `test tui-scenarios` guard the actual runner, not the private
PTY that `tui-driver` gives each scenario. Prepared targets run in the session
created and managed by the existing watchdog (its child is still PID = PGID).

### Launching an isolated campaign

Resolve an installed interpreter with `uv` before starting the campaign and
use an absolute launcher from the candidate for **both** checkouts. Run the
launcher before your existing sandbox and `nice` wrapper. Have the campaign
supervisor start or `exec` the owner itself and signal that PID directly; do not
put a timeout only around a child of the owner. For example, an A/B record
subshell migrates `timeout -k 30s 1200s` as follows (`enter` is the absolute
path to the existing sandbox/nice entry script):

```sh
py=$(uv run --offline --no-project --no-python-downloads python -I -S -c 'import sys; print(sys.executable)')
launcher=/absolute/candidate/tools/run-test-detached.py
(
  exec "$py" -I -S "$launcher" own --timeout 1200 --kill-after 30 -- \
    /bin/bash "$enter" "$root" "$checkout" env NEFOR_FLOW_GATE_FIRST="$order" \
    bun --no-env-file tests/flows/run.ts "$@"
) </dev/null >"$lane.stdout" 2>"$lane.stderr"
```

Keep the original runner arguments, capture taps, and policies when migrating
an existing lane. For the 90-second preflight with a 5-second kill grace use
`own --timeout 90 --kill-after 5`; leave both options off for the previously
uncapped whole flow. Do not copy the A/B deadline onto the whole flow or
substitute the inner watchdog/test deadlines. When the campaign invokes
candidate Just recipes, pass `just --no-dotenv test_isolation=require-isolated
check default` (or `check flows`, including inside any observation shell). This makes
nested detachment impossible on that route: the recipe either verifies the
current state and execs in the same session/group, or fails. This Just setting
is not proof of isolation and requires no environment marker to survive an
`env -i`. A baseline without the setting just runs its original command under
the outer owner. `just test tty-isolation` exercises the launcher without
starting the product.

The owner streams separate stdout and stderr, signals its own test group with
TERM then KILL, and reaps its exact direct child. On Darwin it repeats KILL
and checks exact group membership before reaping the leader, within the
existing one-second post-KILL wait budget (including on supervisor error).
`group cleanup incomplete` means that the group could not be verified before
cutoff; a would-be success then returns 125. This check covers forks that stay
in the owned group, not processes moving between groups during fork or joining
from a separate group after the observation. It preserves ordinary child
status; owner cancellation returns `128 + signal`, and a deadline returns 124
(137 if the direct command needed KILL). On exit, output drain is bounded even
if an independent writer still holds a capture pipe. The owner reports
`capture incomplete` on stderr if it could not finish either stream; if it
cannot report this and the command succeeded, it returns 125 instead. Treat
that diagnostic as incomplete evidence regardless of the command's status.
The launcher is not a network sandbox, cannot clean up if it receives SIGKILL,
and does not take ownership of separate groups such as the driver's private
PTY session or a watchdog's child session. Their existing lifecycles still
apply.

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
workers, and cancellation with late native results. The image-completion case
checks that a large tool image appears once in the canonical fact and that its
completion and settlement frames carry metadata only. The saved-session process
fixture still expects saved rows on the bus. It must move them through `read_old`
before it can verify the current reconstruction contract. These process
witnesses complement the focused boundary/manager tests; an isolated synchronous
facet fixture is not evidence for that transport claim.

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

| Behavior                                                                                      | Witness                                                                                                                                   |
| --------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| Editing, paste, submit, resize, generic mouse/link events, wheel and commanded scroll         | Native terminal pump tests; engine input/layout tests cover the primitives.                                                               |
| Streaming while scrolled away; submit repins                                                  | Native keyed append plus explicit repin in the receiver; the stock model test requires the submit to issue the transcript scroll command. |
| Drag-to-copy after the anchor has scrolled off either edge                                    | Native mouse input and encoded release; exact selected rows, stationary auto-scroll, and stopping at release.                             |
| Animation samples elapsed time and stops on the last frame                                    | Native receiver/renderer clock test; animation units cover the sampler.                                                                   |
| Mid-message `@` completion, subdirectory filtering, arrows, Tab, Escape, slash coexistence    | Stock model with a deterministic filesystem listing.                                                                                      |
| Admission, switch/reopen, queued echo ownership, model selection correlation, result ordering | Executor frontend and chat transition tests. Session flows retain their independent process/recorded-history assertions.                  |
| Help, slash and permission feedback, session switch, and overflowing sidebar navigation       | Stock TUI scenarios.                                                                                                                      |

Retired: the copied Rust/Lua host and its in-process engine/transport, the
frozen pre-extraction reducer and alternate Lua-terminal composition, and the
Python witness for the removed terminal stdin/stdout chat protocol. Counter
fixtures that assert Lua callback dispatch, embedded filesystem/global APIs,
height-cache/measurement and virtual-window internals, and snapshots coupled
to the old harness do not define native frontend contracts. Pure drawing,
input-state, and diff checks already exercised by native suites are not
repeated. The deleted chat suite was broader than its replacements: for
example, the native path does not here re-qualify all inspector and tool
presentation cases, all old popup hit tests, or the on-disk input history and
`@` file inlining edge cases. They are not inferred from passing model tests.
