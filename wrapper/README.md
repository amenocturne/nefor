# Staged wrapper handoff (Unix)

From the checkout, build `cargo build --locked -p nefor -p nefor-wrapper` and run
`uv run --offline --no-project wrapper/tests/test_next_session.py`. Nothing is installed.
The fixture stages `nefor-wrapper` as `nefor` outside the data root and the unchanged engine and connector as `data/bin/nefor-engine` and `data/bin/nefor-connector`. Neither private executable is found via PATH. `target/debug/nefor` and `just run-example` remain the existing launcher.

The positional data and config directories belong only to this experiment. Each launch gets a private Unix listener; the engine passes `run --channel PATH` through to Lua without opening it. The fixture starts the connector as an ordinary subprocess, not a bus peer. Engine stdout and stderr are not protocol streams.

Only the lifecycle exchange is implemented: one JSON line `{"next_session":{"permission_mode":"auto","resume":"id"}}` (`resume` omitted for new), acknowledged with `{"accepted":true}`. This is a staging detail, not a public protocol. The fixture waits for a valid ACK and the connector's clean exit before it flushes and requests graceful shutdown. If the connector cannot start, exits without an ACK, or exits unsuccessfully, the fixture requests graceful shutdown with a nonzero code. The wrapper reaps the engine and only passes the requested arguments to a replacement after a successful engine exit. A successful exit without a request ends the wrapper; a listener, request parse, or ACK write error reported to the wrapper takes its existing kill-and-wait path.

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
