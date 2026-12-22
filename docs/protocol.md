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
(`actor.invoke_from_plugin_batch` in `lua/core/actor.lua`); that actor decides
what to publish and what to write to the plugin's stdin.

## Plugin lines

Stdin and stdout carry lines; stderr is logging and never reaches the bus.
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
  the actor's `on_failed`, or raised again after the batch;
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
- `nefor.engine.try_send_indexed(payload, target?)` opts into an append receipt. It returns `index, nil` on success or the same `nil, { code, message }` on rejection. `index` is the one-based position the engine assigned when appending, including any published saved prefix and intervening rows. It identifies an occurrence only within this in-memory log, not a delivery, a saved journal position, or an application sequence.
- `nefor.engine.check_frame(payload)` checks the same framing without publishing, delivering, or writing to the bus log. It returns the same success or error values as `try_send`; it does not reserve delivery capacity.
- `nefor.engine.deliver(peer, payload)` queues one line for a peer’s stdin without appending a bus-log entry.
- `nefor.engine.deliver_batch(peer, payloads)` queues a finite ordered batch for one peer without appending bus-log entries. Earlier deliveries are written first; later deliveries and connection close cannot overtake the batch.

All six bindings normalize one optional final LF and reject remaining literal LF. JSON-escaped `\\n` remains ordinary content; this check does not parse JSON, and no size limit applies. Rejected sends publish nothing. `deliver_batch` validates every member before any enqueue: a later invalid member admits none.

Both delivery calls return `true, nil` on enqueue or `nil, { code, message }` on refusal. The code is `invalid_framing`, `unavailable` (no open input), or `writer_closed` (the writer disconnected during enqueue). Enqueue does not confirm writing, consumption or execution. Do not retry a batch: a writer failure can leave a prefix queued. A refusal settles only the matching request; only observed process loss settles all outstanding requests for that peer.

Invalid arguments still raise. `send` raises on admission failure; `nefor.engine.error_kind(err)` identifies `invalid_framing` on the caught error. All three send bindings are publication, not delivery acknowledgements: the optional target is routing metadata consumed by Lua, and may identify an in-VM actor.

`nefor.bus.on_event(pattern, handler)` reads matching entries from the start of the canonical log and then follows its tail. It calls `handler(entry, before_attachment)`: the second argument is true for entries already appended when that handler registered, whether or not they had been delivered yet. `core.actor` passes the same argument to `receive_msg`. It is local to that subscription, not a wire field or an indication that the entry came from a saved session. Stateful subscribers can still consume startup announcements and recorded facts during catch-up; subscribers that execute requests use that flag to avoid admitting earlier commands as new work.

`nefor.bus.on_entry(handler)` has the same cursor and attachment semantics but visits every raw log entry in order, even when there is no decodable `body.kind`. It shares the subscription order with `on_event`; neither subscription changes routing to peers.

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

A resuming config publishes saved rows before enabling live producers and calls
`nefor.bus.set_resumed_predicate(fn)` with a function that classifies one-based
positions. Only Lua views get `entry.historical == true`; it is not a recorded
field and is independent of `before_attachment`. `nefor.bus.on_fold(handler)`
visits resumed and live rows in order, even on late attachment. Fold handlers
must not run effects for resumed rows.
Pass `true` as the second argument to `on_fold` to receive
`handler(entry, before_attachment, index)`, where `index` is the one-based log
position. It is not a field of `entry`. Ordinary `on_event`/`on_entry`
subscriptions exclude imported rows.

Only `Publish` appends to the log. The executor serializes each `LogEntry` as a string, both for individual sends and for imported batches. It decodes the strings on read. Process output, faults, exits and direct deliveries are not log entries. Lua decides what to publish and which rows to persist in the session journal.

## Replay

Long-term session resume is owned by lua/libs/sessions.

The sessions library uses a fresh `resume_id` for each startup opening of a
saved session. A composition can allocate it with `new_resume_id()` before
actor initialization and pass it as the third argument to `sessions.init_import`.
A resume reads the journal once and seeds it as the start of the log
(`historical` rows, never delivered to plugins and never written again);
then `sessions.session_start` (with `from_import`) and the matching
`sessions.resume_done` follow. An older opening's completion does not end
it. `sessions.transition_failed` carries the `resume_id` if startup
preallocated the ID.

The recorder identifies itself with an engine-lifetime `producer_id`. A
fresh `session_start` has no `resume_id` and omits `from_resume` or sets it
to `false`. A resumed start has `from_resume: true` and a non-empty
`resume_id`. For startup correlation, `request_id` is optional;
when present it must be a non-empty string.

The example agent switches sessions only through its supervised frontend.
Its private handoff retires the old engine before booting the replacement;
there is no live session-switch request.

Seeded rows keep their exact payloads and are never written to a plugin again.

## Errors and shutdown

A line a plugin's actor cannot decode or handle is logged and skipped; it fails
only itself. Actors report failures for the requests they handle.

When a Lua callback raises, the executor logs the error and publishes
`{"kind":"actor.handler_failed","message":"…"}` from `engine`, for every kind of
callback. The message is valid UTF-8 of about 2 KB at most. An error raised
while handling this event is only logged. It reports a bug and is not the
outcome of any request.

Writer queues have no cap: a peer that reads slowly is never dropped or cut off; the engine logs how far behind it is (lines, bytes, the oldest line's age) and whether it is still reading. Frame admission does not bound serialization or value-construction allocations.

Process observations queue for the spawning client until it opens a read with `ReadFrom`. They are never replayed. The executor passes stdout to `invoke_from_plugin_batch` and reports faults and exits to `on_process_observation(observation)` on the Lua owner thread:

- `transport_error { peer, phase, reason }`: a framing, read or write fault on that process's pipes. `phase` is `read`, `write`, or `flush`; `reason.kind` is `invalid_utf8`, `read_io`, `write_io`, or `flush_io`. A pipe fault does not invent an exit.
- `exit { peer, outcome }`: the OS wait outcome, `clean_exit`, `exit_code` (with `code`), `signal` (with `signal`), `crash`, or `unknown`. Every stdout line the process wrote before exiting has already reached Lua.

A failed spawn returns a `ProcessResult` error, not an exit observation. Ordinary process exits do not stop the engine. The engine exits on `nefor.engine.exit(code)` or when the initial command terminates. There is no shutdown message: the config can close stdin with `nefor.engine.close_input(peer)` and the plugin stops on EOF. See `examples/nefor-agent/runtime/shutdown.lua` for the example’s stop policy.
