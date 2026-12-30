# The nefor frontend

The `nefor-wrapper` package builds `nefor`. Install it alongside `nefor-engine`
and `nefor-lua-executor` at its canonical path. The public command can be a
symlink. See the [CLI reference](../docs/reference/cli.md) for examples,
controls and exit codes.

`nefor` starts one engine per session. The engine starts the supplied executor
command unchanged. Lua uses `nefor.process.connect_unix_lines` to connect
directly to the private Unix socket named by `--channel`. On a switch, Lua
sends `next_session` and waits for `accepted` before ending the session.
`nefor` starts the replacement only after reaping the successful engine.
The engine does not parse frontend arguments or display messages.

- In a terminal, the first connection opens the [terminal](tui/README.md)
  in the process of `nefor`. It stays open across session switches with what was typed
  meanwhile; only the engine and its session are replaced. When the person leaves,
  `nefor` tells Lua `frontend_quit` once the terminal is given back.
- In `exec`, the same config actor forwards events instead of drawing. The
  frontend assigns request IDs and sends controls after readiness. A local
  control socket is separate from the private channel: clients send plain
  controls and receive a projection from Lua followed by live events. The
  frontend keeps no transcript.

On exec shutdown, Lua settles work and waits for the matching journal flush.
The frontend acknowledges `flushed` with `flush_received` so Lua knows the
last queued writes reached the frontend before stopping the engine. A turn
completion alone is not evidence of a clean exit.

## Principles

**Keep display and CLI plumbing separate from config policy.** `wrapper/` owns
the `nefor` command line, session lifecycle, sockets, logs and terminal
rendering—never what a config chooses to show, how an agent behaves or any
application-specific workflow rules.
