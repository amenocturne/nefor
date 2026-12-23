# Current protocol

How the engine, the executor and plugins talk today. It describes the shipped
behaviour, not a frozen specification.

## Boundary

The engine starts processes, carries their lines without parsing them or
limiting their size, and keeps the ordered in-memory bus. The executor is the
engine's initial process and hosts Lua. Sessions, persistence and resume belong
to the config, through `lua/libs/sessions`.

A plugin is a process the config starts. It never touches the bus. Each
plugin's stdout lines go, as written, to the Lua actor that spawned it
(`spec.on_stdout` in `lua/core/actor.lua`); that actor decides
what to publish and what to write to the plugin's stdin.

## Plugin lines

Stdin and stdout carry lines; stderr goes to the caller or the executor’s stderr.
Inside the repository every plugin speaks JSON lines, built on
`lua/libs/json-lines-plugin`:

- the plugin's first stdout line is `{"ready":true}`; its actor announces it on
  the bus if other actors need to know;
- a plugin whose actor forwards bus messages reads `{"from", "body"}` lines and
  writes bare bodies, which the actor publishes under the plugin's name; a
  plugin that only answers calls may use a request shape of its own
  (`git-worktree` reads `{id, operation, args}`);
- each line is handled on its own: a line that fails to decode or to handle is
  logged and skipped, and a failed line with a string `id` is answered through
  the actor's `on_failed`, or raised again for that line;
- there are no size limits.

The runner starts `command[1]` directly; it does not invoke a shell, set a
per-plugin working directory or environment, or discover plugins. The wrapper
exports resolved `NEFOR_CONFIG_DIR` and `NEFOR_DATA_DIR` before the engine
starts. The config registers the exact command. See
[`plugin-authoring.md`](plugin-authoring.md).

## Bus publishing and delivery

The Lua executor exposes these `nefor.engine` bindings:

- nefor.engine.send(payload, target?) publishes a Step entry to the engine's in-memory bus. Lua subscribers run when the executor reads the new entry back.
- `nefor.engine.try_send(payload, target?)` uses the same publication path and returns `true, nil` on success or `nil, { code, message }` on admission rejection. `code` is `invalid_framing`; `message` is the executor's diagnostic string. Invalid Lua arguments still raise.
- `nefor.engine.try_send_indexed(payload, target?)` opts into an append receipt. It returns `index, nil` on success or the same `nil, { code, message }` on rejection. `index` is the one-based position the engine assigned when appending, including rows already in the log and any intervening appends. It identifies an occurrence only within this in-memory log, not a delivery, a saved journal position, or an application sequence.
- `nefor.engine.check_frame(payload)` checks the same framing without publishing, delivering, or writing to the bus log. It returns the same success or error values as `try_send`; it does not reserve delivery capacity.
- `child:write(payload)` queues one line on the child’s stdin without logging it on the bus.

All five bindings normalize one optional final LF and reject remaining literal LF. JSON-escaped `\\n` remains ordinary content; this check does not parse JSON, and no size limit applies. Rejected sends publish nothing.

`child:write` returns `true, nil` on enqueue or `nil, { code, message }` on refusal. The code is `invalid_framing`, `unavailable` (no open input), or `writer_closed` (the writer disconnected during enqueue). Enqueue does not confirm writing, consumption or execution. A refusal settles only the matching request; only observed process loss settles all outstanding requests for that peer.

Invalid arguments still raise. `send` raises on admission failure; `nefor.engine.error_kind(err)` identifies `invalid_framing` on the caught error. All three send bindings are publication, not delivery acknowledgements: the optional target is routing metadata consumed by Lua, and may identify an in-VM actor.

`nefor.bus.on_event(pattern, handler)` listens for matching entries appended after it registers. It calls `handler(entry)`; it does not catch up over earlier entries.

`nefor.bus.on_entry(handler, start_position?)` visits every raw log entry,
including rows without a decodable `body.kind`. `start_position`, when supplied,
is an inclusive one-based position; zero is invalid. The handler receives
`(entry, position)`, where `position` is one-based. Registration returns the log
end captured at that moment. With a start position, the subscription delivers
entries from that position through the captured end, then later appends in
order; without one, it starts at the captured end and sees only later appends.
This cut includes entries already appended but not yet dispatched. Neither
subscription changes routing to peers.

`nefor.engine.check_log_entry(row)` returns `true` for a valid `{ts, origin, target?, payload}`
row without publishing it. `nefor.engine.publish(batch)` converts the entire dense
array before appending anything. For a malformed row either function returns
`nil, {code = "invalid_log_entry", message = ...}`; no prefix is published.

On success `publish` returns the last position in the in-memory log. An empty batch returns
its current tail (zero for an empty log) without appending. The engine does not
stamp these rows, parse their payloads, or deliver them to subprocesses. If
stdio closes before the reply, publication is unknown; do not retry blindly.

The executor uses the same command-framed `publish` and `read_from` operations
as other bus clients. `read_from` opens a one-based inclusive read; catch-up and
later writes both arrive as positioned `entry` frames. A publish result confirms
in-memory admission, not consumption or journal persistence.

Only `Publish` appends to the engine log. The executor serializes each `LogEntry` as a string and decodes those strings on read. Saved-session rows are not sent through `Publish`; process output, faults, exits and direct deliveries are not log entries. Lua decides what to publish and which rows to persist in the session journal.

## Reading a saved session

The Lua composition owns session storage and reads a saved session to restore
actor state. The example sessions library validates the journal and returns its
rows to the composition; it does not append them to the engine log or send them
to plugins.

An actor may provide `read_old(rows, saved_count)` alongside its live
`receive_msg(entry)` handler. `core.actor` calls `read_old` once with the saved
rows followed by the bus prefix visible at that actor's subscription cut;
`saved_count` is the number of rows from the saved journal. Once that callback
finishes, `receive_msg` receives entries appended after the cut. `read_old` is
for restoring actor-local state only: it must not invoke tools, publish
messages, or otherwise repeat effects. Actors that need no old state omit it.
The bus itself has no saved-session marker or resume-specific subscription.

The sessions library publishes the same live `sessions.session_start` event
when it starts a new session or reads a saved session. It publishes
`sessions.transition_failed` when it cannot open a session. Components handle
these ordinary messages in their own way; neither event says whether the
session came from disk. The example agent switches sessions through its
supervised frontend, which shuts down the old engine before starting the
replacement; there is no live session-switch request.

## Errors and shutdown

A line a plugin's actor cannot decode or handle is logged and skipped; it fails
only itself. Actors report failures for the requests they handle.

When a Lua callback raises, the executor logs the error and publishes
`{"kind":"actor.handler_failed","message":"…"}` from `lua-executor`, for every kind of
callback. The message is valid UTF-8 of about 2 KB at most. An error raised
while handling this event is only logged. It reports a bug and is not the
outcome of any request.

Writer queues have no cap: a peer that reads slowly is never dropped or cut off; the engine logs how far behind it is (lines, bytes, the oldest line's age) and whether it is still reading. Frame admission does not bound serialization or value-construction allocations.

Process observations queue for the spawning client until it opens a read with `ReadFrom`. They are never replayed. The executor runs each child's callbacks on the Lua owner thread. A broken pipe is logged, not a process exit. Invalid UTF-8 or a read failure on stdout closes the child's input. Already accepted writes may still be lost; a live child that stops reading and never exits can leave requests unanswered.

A failed spawn returns a `ProcessResult` error, not an exit observation. Ordinary process exits do not stop the engine. The engine exits on `nefor.engine.exit(code)` or when the initial command terminates. There is no shutdown message: the config can close stdin with `child:close()` and the plugin stops on EOF. See `examples/nefor-agent/runtime/shutdown.lua` for the example’s stop policy.
