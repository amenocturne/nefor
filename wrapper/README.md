# Staged wrapper handoff (Unix)

## Installed launcher (fresh source opt-in)

`nefor-launcher` adds a native entry point that reuses the staged supervisor and
connector. A bare launch or `run` can use supervision on the controlling
foreground terminal. With `run`, you can pass `--frontend tui`, `--prompt TEXT`,
one of `--mode safe`, `--mode auto`, `--mode yolo`, or `--yolo`, and an explicit
session ID via `--resume ID` or `--session ID`. Recognized options may appear
in any order; repeated selectors must name the same ID. The initial startup
arguments are passed unchanged to the first engine only. Other argument
shapes, including CLI/headless, help, redirects and subcommands, go directly
to the sibling `nefor-engine` via `exec`; the engine and example agent still own
their diagnostics.
Supervision requires a matching stock marker, read-only install descriptor,
example agent tree, prepared runtime and binaries; no environment variable can opt
into it. If those checks fail, the launcher executes the engine directly.

Only a fresh stock source install can publish the launcher and its descriptor
and marker: set `NEFOR_PRIVATE_SOURCE_REVISION` to the exact checkout commit
and run `just install source safe` with no existing example config or config
override. This is an install-time opt-in, not a launch-time switch. Ordinary
source installs, retained configs, release bundles, and Homebrew installs
remain unmarked and use the engine directly. Fresh opted-in installs publish the
split descriptor last. It binds the full build revision and complete executable
inventory, including the separate Lua-free broker, standalone Lua child, legacy
engine, TUI, connector, and launcher. On Darwin the installer signs and verifies
the staged binaries before hashing. The old embedded descriptor still selects
its original route. Once a split launch is selected, startup or generation
failure never relaunches the embedded engine.

## Stock startup PTY witness

In the existing no-IP PTY sandbox, use a disposable, prepared stock source
layout under checkout `tmp/`, with its matching descriptor, example config and warm
runtime. Point `HOME` and the XDG roots at that layout; do not use a personal
install. Run:

```sh
uv run --offline --no-project wrapper/tests/test_stock_startup.py \
  "$HOME/.local/bin/nefor" /path/to/tui-driver "$PWD/tmp/stock-startup"
```

The output directory must not already exist. The script runs only the stock
mock provider. It checks startup selector routing, fresh and replacement
turns, durable completion, and rejection and recovery. The direct raw TUI is
a strict rejection control; the raw CLI retains its legacy cooperative
reader, which can skip malformed JSONL. The witness doesn't run or qualify
the installer.

Stock supervised startup validates the saved wire and conversation fold and
prepares the exact correlated private restore frames before opening the
writer or seeding history. An initial rejection keeps the frontend available
for an unopened retry; that handoff does not flush a nonexistent writer. A
replacement independently validates its opening rather than trusting the old
engine's read-only journal check. If it refuses before activation, it reports
why in the same TUI. The prior engine is already gone; `/resume` and `/new`
retry from the unopened replacement without flushing a nonexistent writer.


Unsupervised direct TUI resume admits the saved frames, projected conversation
frames, and routed peer bytes before opening the writer. Both TUI paths
validate the frozen bytes with the same stamped envelope parser used by the TUI. Publication can still
fail later. The recorder closes that writer and publishes the matching failure;
peers can leave even a partial chunk without a fabricated end or completion.
Already appended rows remain real history. The startup prompt waits for the
successful matching completion, and `/resume` or `/new` can recover in the same
TUI. The real-broker witness is
`cargo test -p nefor --features full-tests --test cooperative_session_resume_integration replay_receipts_deliver`.

## Staging fixture

From the checkout, build `cargo build --locked -p nefor -p nefor-wrapper` and run
`uv run --offline --no-project wrapper/tests/test_next_session.py`. Nothing is installed.
The fixture stages `nefor-wrapper` as `nefor` outside the data root and the unchanged engine and connector as `data/bin/nefor-engine` and `data/bin/nefor-connector`. Neither private executable is found via PATH. `target/debug/nefor` and `just run-example` remain the existing launcher.

The positional data and config directories belong only to this experiment. Each launch gets a private Unix listener; the engine passes `run --channel PATH` through to Lua without opening it. The fixture starts the connector as an ordinary subprocess, not a bus peer. Engine stdout and stderr are not protocol streams.

Only the lifecycle exchange is implemented: one JSON line `{"next_session":{"permission_mode":"auto","resume":"id"}}` (`resume` omitted for new), acknowledged with `{"accepted":true}`. This is a staging detail, not a public protocol. The fixture waits for a valid ACK and the connector's clean exit before it flushes and requests graceful shutdown. If the connector cannot start, exits without an ACK, or exits unsuccessfully, the fixture requests graceful shutdown with a nonzero code. The wrapper reaps the engine and only passes the requested arguments to a replacement after a successful engine exit. A successful exit without a request ends the wrapper. A listener, request parse, or ACK write error ends the generation and triggers bounded cleanup.

There is no deadline for startup or an idle private connection. The relay polls
reads and writes separately and holds at most one frame per direction (plus
fixed read-ahead buffers). Input already selected is written before the handoff
ACK, and earlier display frames are flushed before that ACK. A read can see
immediate EOF while a write is blocked, but EOF behind unread bytes is not
portably observable without consuming those bytes. Before teardown, a pending
write or flush with no progress for five seconds fails the channel explicitly;
it does not drop a frame and carry on. Idle connections have no write timer.

Once a handoff, channel EOF, frontend stdout EOF, successful engine exit,
or a wrapper-directed SIGINT or SIGTERM starts teardown, the wrapper allows up to five seconds (the broker's two-second
loss grace, its two-second forced exit and one second to reap) to finish the generation.
A success observed at or after the cutoff cannot authorize replacement, even
if the generation and timer become ready together. The wrapper also checks
again immediately before calling spawn. On final exit the frontend gets a
separate five seconds to restore the terminal after stdin closes, with stdout
drained concurrently. Forced cleanup signals only the direct child and bounds
the reap wait; a forcibly killed frontend cannot run its terminal guard. The
original engine failure status takes precedence over cleanup errors. Run
`uv run --offline --no-project wrapper/tests/test_teardown.py` after building the
wrapper to exercise these paths with fake children.

Once the supervisor observes a wrapper-directed SIGINT or SIGTERM, it will
not start another generation. The replacement commit point is the final
signal check immediately before the synchronous spawn: if that check returns
without observing a signal, the supervisor commits to the spawn. This is not
an atomic veto on earlier OS delivery. Tokio may not yet have made a delivered
signal observable; a pending signal can therefore apply to the newly owned
engine instead.

On observation, the wrapper sends one SIGINT to the engine it still owns
(the engine's cooperative signal; it has no SIGTERM handler) and keeps the
relay active within the shutdown bound. If teardown already started, the
existing cutoff still applies; further signals do not reset it. The wrapper
exits with status 1 and its original interrupt or termination diagnostic.
If the forwarded signal arrives before the engine installs its handler, or
the engine cannot finish shutdown by the cutoff, cooperative cleanup is not
guaranteed.
The wrapper only owns and can forcibly reap its direct children; the engine's
separately scheduled plugin and subprocess groups may survive an engine hard
kill. The wrapper does not signal those groups.

The wrapper cannot tell that a live config failed to connect, or that an ACK it wrote to the socket failed to reach Lua over the connector's stdout. The config must turn those outcomes into engine exit; a config that stays silent and keeps the engine alive is indistinguishable from one still starting or draining. The offline fixture checks the successful transcript and separately checks spawn failure, connect failure, and ACK loss through a broken stdout pipe. The replacement uses `sessions.init_import` before publishing anything: it
seeds the empty in-memory log from the drained session file and sends the new
opening marker after the original rows. The staged import requires every
JSONL row (including the header and last row) to end in a newline, as the
writer does. It rejects an unterminated file without modifying it.
The composition supplies a validator; conversation facts are checked with the
production fold before the log is seeded. Rejection emits only the current
opening's failure, not a fold diagnostic or a successful opening marker.
The fixture checks early and late fold
readers against the unchanged disk prefix while effect handlers follow only the
live tail. The fixture reads the file into a batch; raw startup uses cooperative replay.
The installed stock launcher above uses the real private TUI, not this
lifecycle-only fixture.

The `large` case imports over 18 MiB, including a payload at the native line
limit and more targeted events than the native writer queue can hold. A real
NCP peer readies after startup and receives fresh activity, but none of the
imported events enter its writer queue. Early and late folds see exact original
rows; the file is unchanged during seeding. `large-invalid-tail` rejects a
malformed canonical row after the valid prefix, without exposing that prefix
or appending to the file. Early and late conversation-manager actors use the
same production fold as the example agent and restore the same projection and model
context without publishing replacement facts or deltas. An ordinary actor
subscription still cannot see imported facts.

The example agent's cold-import CLI process test stages two composition choices:
set `read_imported` on the conversation manager and the lead, and start the
CLI and call `sessions.init_import` with its request ID and the conversation
validator before the first boot publication. The existing context
query and lead projection then supply the first fresh provider turn. Unmarked installs still use the legacy startup/switch path.

## Detached executor recovery staging

The staging-only `--detached` switch expects a broker adapter that owns a
separate Lua process and writes one newline-terminated status record to
`NEFOR_PRIVATE_EXECUTOR_REPORT`. This file is below the generation's private
directory and is consumed only after the wrapper waits for the broker. The
record keeps the executor's actual wait, selected shutdown, host completion,
and forced drain separate. A missing executor wait cannot authorize opening a
new writer; a broker exit, channel EOF, or a requested shutdown isn't a wait
for Lua. With a terminal open, every other ending of a detached generation
parks that terminal with the loss report instead of exiting under it: a relay
error, a drain timeout, a handoff the engine did not confirm, an unsuccessful
broker exit, or a replacement that fails before its connector connects. The
report then also carries the wrapper's own observation (`wrapper_error`). Only
a wrapper signal, or a failure before any terminal exists, still exits. The
drain bound is derived from the broker's loss-teardown grace plus its forced
exit window (`nefor_protocol::private_executor::WRAPPER_DRAIN_LIMIT`), so the
two sides do not race on separate constants. Check these endings with
`uv run --offline --no-project wrapper/tests/test_loss_parking.py` after building
the wrapper.

The recovery-aware frontend stays alive across a drained connection and gets
an `executor_lost` control frame. While parked, only a `recover_session` request
with the supplied generation token is accepted. Ordinary input and stale
handoffs are not forwarded, and the original startup prompt is not carried
into the replacement. This does not invent a flush or change session import.

The staging switch still uses its existing adapter. The installed launcher
still invokes the ordinary engine. Neither selects the split artifacts.

## Matched-artifact supervisor fixtures (not an installed launch)

The private supervisor can take already-vetted absolute broker, executor,
legacy engine, config and data paths, a qualified terminal command, and the
full build revision. It launches the supplied broker with the supplied Lua
executor, passing the legacy engine only as composition identity. There is no
binary search or fallback. A future authorized installed launcher must verify
provenance and select this plan before calling it.

For local macOS release fixtures, use one release directory containing the
matched `nefor-private-broker` (built without default features),
`nefor-private-executor`, `nefor`, and the matching mock plugin, MAG, basic
tools, tool gate, and Git worktree binaries. Add the wrapper fixture, connector,
watchdog, and TUI from a checkout with the supervisor change:

```sh
export CARGO_NET_OFFLINE=true
cargo build --locked --release -p nefor-wrapper -p nefor-tui -p nefor-test-watchdog
cargo build --locked --release -p nefor-wrapper --example installed-detached-supervisor-fixture
sh wrapper/tests/installed_detached/run.sh target/release "$revision"
sh wrapper/tests/installed_detached/stock.sh target/release "$revision" "$(command -v da)"
```

Set `revision` to the exact Git revision of the three engine artifacts (not
necessarily the wrapper checkout's HEAD). Both fixtures require `jq`; the
stock PTY fixture also requires `tui-driver` and `da` 0.3.0. Neither installs
anything or permits IP networking. The first uses disposable Lua and a mock
frontend to check confirmed handoff and explicit recovery. The second uses
stock chat and the stock mock provider, kills the real Lua child, and checks
that the same TUI waits for a typed `/resume`, restores the old journal and
its correlation, and does not replay provider/tool work.

The supervisor reads the private report only after broker wait. A completed
drain and known executor wait are necessary for recovery; a selected zero
status also needs host completion and a clean executor wait to confirm a
handoff. The report does not attest session persistence. Normal stock handoff
still requires the active writer's matching flush; after loss, explicit recovery
uses the existing strict session import rather than claiming the writer flushed.
