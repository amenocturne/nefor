# Staged wrapper handoff (Unix)

## The public `nefor`

`nefor` (`src/bin/nefor.rs`) is the only public entry point. Every launch runs
`nefor-engine` with `nefor-lua-executor` as its initial command, passing
`nefor-engine` as the composition identity. The engine and executor must sit
beside the launcher’s canonical path; terminal runs also need `nefor-tui`
there. A missing sibling is an error that names the path.

It reads `--config`, `--data-dir` and `--log-file` (before `run`), resolves them
(flags, then `NEFOR_CONFIG_DIR`/`NEFOR_DATA_DIR`, then XDG), sets
`NEFOR_CONFIG_DIR` and `NEFOR_DATA_DIR` for the engine, and passes every token
after `run` to the config unchanged. The engine runs its arguments as one
command and does not interpret them. For headless launches the engine inherits stdout and stderr, and the wrapper
returns its exit status. For terminal launches the wrapper
starts `nefor-tui` on the private channel when the config connects. For TUI
runs the wrapper appends the shared engine and executor stderr to the selected
log file unless `NEFOR_LOG_STDERR` is nonempty. If the engine fails before the
TUI starts, the wrapper prints the log path and replays the new log bytes on
stderr. See the [CLI reference](../docs/reference/cli.md).
In a Cargo target directory the same layout holds, so tests run
`target/debug/nefor`.

The engine runs in its own process group, so a terminal Ctrl-C reaches only the
wrapper. In the TUI, Ctrl-C is a key the config handles (one press shows the
quit popup, the second asks the config to stop). For the CLI, the wrapper sends
one `{"kind":"interrupt"}` line over the private channel after SIGINT, holding
it until the config connects; the config stops and exits 130. Later SIGINTs do
nothing. SIGTERM to the wrapper sends SIGTERM to the engine, which ends it; its
children then see EOF and stop.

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
composition’s read-only journal check. If it refuses before activation, it reports
why in the same TUI. The prior engine is already gone; `/resume` and `/new`
retry from the unopened replacement without flushing a nonexistent writer.

## Staging fixture

From the checkout, build `cargo build --locked -p nefor -p nefor-wrapper` and run
`uv run --offline --no-project wrapper/tests/test_next_session.py`. Nothing is installed.
The fixture stages `nefor-wrapper` as `nefor` outside the data root and the unchanged engine and connector as `data/bin/nefor-engine` and `data/bin/nefor-connector`. Neither private executable is found via PATH. `target/debug/nefor` and `just run-example` remain the existing launcher.

The positional data and config directories belong only to this experiment. Each launch gets a private Unix listener; the engine passes `run --channel PATH` through to Lua without opening it. The fixture starts the connector as an ordinary subprocess, not a bus peer. Engine stdout and stderr are not protocol streams.

Only the lifecycle exchange is implemented: one JSON line `{"next_session":{"permission_mode":"auto","resume":"id"}}` (`resume` omitted for new), acknowledged with `{"accepted":true}`. This is a staging detail, not a public protocol. The fixture waits for a valid ACK and the connector's clean exit before it flushes and calls `nefor.engine.exit(0)`. If the connector cannot start, exits without an ACK, or exits unsuccessfully, the fixture exits with a nonzero code. The wrapper waits for the engine and starts the requested replacement only after a successful engine exit. A successful exit without a request ends the wrapper; a nonzero exit or a signal discards the request.

There is no deadline for startup or an idle private connection. The relay polls
reads and writes separately and holds at most one frame per direction (plus
fixed read-ahead buffers). Input already selected is written before the handoff
ACK, and earlier display frames are flushed before that ACK. A read can see
immediate EOF while a write is blocked, but EOF behind unread bytes is not
portably observable without consuming those bytes. Writes have no timer; a
frame is never dropped.

Config EOF on the private channel is not an engine exit: the wrapper keeps
waiting for the engine. If the executor terminates, the engine exits too.
A hung executor can keep the engine running indefinitely.

The wrapper cannot tell that a live config failed to connect, or that an ACK it wrote to the socket failed to reach Lua over the connector's stdout. The config must turn those outcomes into engine exit; a config that stays silent and keeps the engine alive is indistinguishable from one still starting. The offline fixture checks the successful transcript and separately checks spawn failure, connect failure, and ACK loss through a broken stdout pipe. The replacement uses `sessions.init_import` before publishing anything: it
publishes the saved session file to the empty bus and sends the new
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
