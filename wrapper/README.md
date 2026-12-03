# Staged wrapper handoff (Unix)

## Installed launcher checkpoint (inactive)

`nefor-launcher` adds a native entry point that reuses the staged supervisor and
connector. An explicit argument tail, even `run` alone, goes directly to the
sibling `nefor-engine` via `exec`. Only a bare invocation on the controlling
foreground terminal can use supervision. That path requires a matching stock
marker, read-only install descriptor, starter tree, prepared runtime and
binaries; no environment variable can opt into it. If those checks fail, the
launcher executes the engine directly.

No installer or release route publishes the launcher, descriptor, or marker.
They are staged only by `wrapper/tests/test_installed.py` (same build and runner
as below). The test exercises the real engine and starter before plugin spawn,
then uses controlled child processes for the private handoff. It does not
activate or qualify the stock starter's `run --channel` path. That requires the
coordinated starter change and a cold installed-stock rehearsal before any
publication is enabled.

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

Once a handoff, channel EOF, frontend stdout EOF, or successful engine exit
starts teardown, the wrapper allows up to five seconds to finish the generation.
A success observed at or after the cutoff cannot authorize replacement, even
if the generation and timer become ready together. The wrapper also checks
again immediately before calling spawn. On final exit the frontend gets a
separate five seconds to restore the terminal after stdin closes, with stdout
drained concurrently. Forced cleanup signals only the direct child and bounds
the reap wait; a forcibly killed frontend cannot run its terminal guard. The
original engine failure status takes precedence over cleanup errors. Run
`uv run --offline --no-project wrapper/tests/test_teardown.py` after building the
wrapper to exercise these paths with fake children.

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
live tail. This currently reads the file into a batch; it is not the starter's
cooperative resume path. A real TUI session switch and public launcher cutover
remain separate from this staged handoff.

The `large` case imports over 18 MiB, including a payload at the native line
limit and more targeted events than the native writer queue can hold. A real
NCP peer readies after startup and receives fresh activity, but none of the
imported events enter its writer queue. Early and late folds see exact original
rows; the file is unchanged during seeding. `large-invalid-tail` rejects a
malformed canonical row after the valid prefix, without exposing that prefix
or appending to the file. Early and late conversation-manager actors use the
same production fold as the starter and restore the same projection and model
context without publishing replacement facts or deltas. An ordinary actor
subscription still cannot see imported facts.

The starter's cold-import CLI process test stages two composition choices:
set `read_imported` on the conversation manager and the lead, and start the
CLI and call `sessions.init_import` with its request ID and the conversation
validator before the first boot publication. The existing context
query and lead projection then supply the first fresh provider turn. The
installed launcher and existing TUI still use the legacy startup/switch path.
The wrapper cutover needs the light TUI actor to fold the prefix from the same
bus, forward its display subset over the private channel, and report a failed
import without starting a turn.
