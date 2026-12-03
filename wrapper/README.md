# Staged wrapper handoff (Unix)

## Installed launcher (fresh source opt-in)

`nefor-launcher` adds a native entry point that reuses the staged supervisor and
connector. A bare launch or `run` can use supervision on the controlling
foreground terminal. With `run`, you can pass `--frontend tui`, `--prompt TEXT`,
and one of `--mode safe`, `--mode auto`, `--mode yolo`, or `--yolo`. The
frontend, prompt and mode options can appear in any order, once each. The startup arguments are passed unchanged to
the first engine only. All other argument shapes, including startup resume,
headless, help, redirects and subcommands, go directly to the sibling
`nefor-engine` via `exec`; the engine and example agent still own their diagnostics.
Supervision requires a matching stock marker, read-only install descriptor,
example agent tree, prepared runtime and binaries; no environment variable can opt
into it. If those checks fail, the launcher executes the engine directly.

Only a fresh stock source install can publish the launcher and its descriptor
and marker: set `NEFOR_PRIVATE_SOURCE_REVISION` to the exact checkout commit
and run `just install source safe` with no existing example config or config
override. This is an install-time opt-in, not a launch-time switch. Ordinary
source installs, retained configs, release bundles, and Homebrew installs
remain unmarked and use the engine directly.

## Stock startup PTY witness

In the existing no-IP PTY sandbox, use a disposable, prepared stock source
layout under checkout `tmp/`, with its matching descriptor, starter and warm
runtime. Point `HOME` and the XDG roots at that layout; do not use a personal
install. Run:

```sh
uv run --offline --no-project wrapper/tests/test_stock_startup.py \
  "$HOME/.local/share/nefor/bin/nefor-launcher" /path/to/tui-driver "$PWD/tmp/stock-startup"
```

The output directory must not already exist. The script runs only the stock
mock provider. It checks private fresh/replacement behavior and uses the raw
startup selectors and CLI as controls. An unavailable session shows the
startup popup; the raw reader can instead skip malformed JSONL. The latter
control documents why a readable damaged journal is not equivalent to a
missing file. This witness doesn't run or qualify the installer.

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
or a wrapper-directed SIGINT or SIGTERM starts teardown, the wrapper allows up to five seconds to finish the generation.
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
live tail. This currently reads the file into a batch; it is not the example agent's
cooperative resume path. A real TUI session switch and public launcher cutover
remain separate from this staged handoff.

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
