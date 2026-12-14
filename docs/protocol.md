# Current protocol

This document describes the protocol behavior shipped by the current Nefor Lua/plugin convention. It is not a frozen conformance spec.

## Boundary

The executor hosts Lua. The engine starts processes, carries opaque lines without a size limit and maintains the ordered in-memory bus. It does not parse NCP envelopes for routing, own sessions, choose a session root, or write an on-disk session log. The active composition selects the session root and wires persistence/resume through `lua/libs/sessions`. Plugin lines enter Lua through `core.ncp`; Lua decides whether a line is handshake traffic, a bus event, a direct delivery, or a dropped/error case.

Rust code still shares protocol-adjacent newtypes such as plugin names and timestamps, and Rust plugins may use nefor-protocol codecs. Lua decides which process lines to publish.

## Transport

Plugins are OS processes connected over stdin/stdout. Stdout lines from a plugin are complete JSON values encoded as JSON Lines. Stderr is logging, not bus traffic.

The runner starts `command[0]` directly with `std::process::Command`; it does not invoke a shell, set per-plugin cwd, manage per-plugin env maps, discover a plugin directory, inspect distribution inventory, or attach installation provenance. Children inherit the engine process cwd and environment. The wrapper exports resolved `NEFOR_CONFIG_DIR` and `NEFOR_DATA_DIR` before spawning. Lua registers the exact executable command; Lua/distribution code owns executable and immutable-runtime resolution, including packaged offline closure.

## Plugin-authored lines

The common plugin line shape is a JSON object with type set to system or event and body set to an object containing a kind.

System lines are consumed by the Lua NCP framework. Event lines are plugin speech. Event body must be a JSON object.

Current Lua accepts a plugin-supplied from field on event lines; if absent, it uses the source connection name. Plugins in the shipped ecosystem should not depend on spoofing or overriding sender identity. Treat plugin-authored from as compatibility behavior, not an authority model.

## Ready handshake

A plugin normally sends a system ready body with protocol_version 0.1. The composition replies directly with a timestamped ready_ok from its declared protocol name. The reply does not carry an engine version or enter the bus.

Current checks are intentionally small: protocol_version must be the string 0.1, and duplicate ready messages are rejected. Extra ready-body fields are not rejected by the shipped Lua framework. There is no shipped ready timeout.

Events sent before readiness are rejected with an error direct-delivered to the source plugin.

## Bus publishing and delivery

Lua exposes these engine bindings:

- nefor.engine.send(payload, target?) publishes a Step entry to the engine's in-memory bus. Lua dispatch runs when the executor reads the new entry back.
- `nefor.engine.try_send(payload, target?)` uses the same publication path and returns `true, nil` on success or `nil, { code, message }` on admission rejection. `code` is `invalid_framing` or `frame_too_large`; `message` is the executor's diagnostic string. Invalid Lua arguments still raise.
- `nefor.engine.try_send_indexed(payload, target?)` opts into an append receipt. It returns `index, nil` on success or the same `nil, { code, message }` on rejection. `index` is the one-based position the engine assigned when appending, including any published saved prefix and intervening rows. It identifies an occurrence only within this in-memory log, not a delivery, a saved journal position, or an application sequence.
- `nefor.engine.check_frame(payload)` checks the same framing and size without publishing, delivering, or writing to the bus log. It returns the same success or error values as `try_send`; it does not reserve delivery capacity.
- nefor.engine.deliver(peer, payload) writes one line to one peer stdin without appending a bus-log entry.
- nefor.engine.deliver_batch(peer, payloads) writes a finite ordered batch to one peer without appending bus-log entries. Earlier deliveries are written first; later deliveries and connection close cannot overtake the batch.

All six bindings normalize one optional final LF and reject remaining literal LF. The maximum is `16 * 1024 * 1024` UTF-8 wire bytes, including the one emitted LF. JSON-escaped `\\n` remains ordinary content; the engine does not parse JSON for admission. Rejected sends publish nothing. `deliver_batch` validates every member before any enqueue: a later invalid member admits none. Atomic admission is not atomic writing, peer consumption, callback effects, or execution.

Except for `try_send`, `try_send_indexed`, and `check_frame`, these bindings raise admission/enqueue errors usable with `pcall`. `nefor.engine.error_kind(err)` classifies the caught error as `frame_too_large`, `invalid_framing`, `unavailable`, or `writer_closed` (nil for other errors). A missing or disconnected delivery target is an error, not acknowledged loss. All three send bindings are publication, not delivery acknowledgements: the optional target is routing metadata consumed by Lua, and may identify an in-VM actor.

Rust SDK producers use `nefor_plugin_sdk::checked_send(&sender, message).await`, returning typed `TransportError::FrameTooLarge { bytes, limit_bytes }`, `InvalidFraming`, or `WriterClosed` before enqueue. Producers own small correlated rejection responses; the transport does not infer application IDs. Successful enqueue does not promise OS write or peer consumption. The stdout writer defensively closes on unchecked invalid sends. The bounded stdin reader ends after one size, invalid-UTF-8, or I/O error, without interpreting the oversized remainder as a new frame. A final unterminated EOF frame is still accepted. Malformed bounded JSON is a parse error, not transport death; readiness ignores parse errors but returns terminal transport faults.

`nefor.bus.on_event(pattern, handler)` reads matching entries from the start of the canonical log and then follows its tail. It calls `handler(entry, before_attachment)`: the second argument is true for entries already appended when that handler registered, whether or not they had been delivered yet. `core.actor` passes the same argument to `receive_msg`. It is local to that subscription, not a wire field or an indication that the entry came from a saved session. Stateful subscribers can still consume startup announcements and recorded facts during catch-up; subscribers that execute requests use that flag to avoid admitting earlier commands as new work.

`nefor.bus.on_entry(handler)` has the same cursor and attachment semantics but visits every raw log entry in order, even when there is no decodable `body.kind`. It shares the subscription order with `on_event`; neither subscription changes routing to peers.

`nefor.engine.publish(batch)` appends an ordered array of `{ts, origin, target?, payload}`
rows and returns the last position in the in-memory log. An empty batch returns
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
`handler(entry, before_attachment, index)`, where `index` is the same
one-based position as in `dispatch`'s log table. It is not a field of `entry`.
Ordinary `on_event`/`on_entry` subscriptions and the legacy NCP peer adapter
exclude imported rows; the `dispatch` log view includes them, so configs
which enable seeding must honor the provenance there too.

The canonical bus log contains entries published by the three send bindings and process lifecycle facts appended by the broker. Direct peer delivery, unpublished plugin lines, and the private shutdown callback are not entries. Session persistence is configured in Lua; the engine writes no session JSONL. The session actor opens the file at the first submit and writes the buffered prefix as well as the live tail. Resume currently reintroduces only the reconstruction inputs, not every stored entry.

Default core.ncp routing offers published Step events to ready wrappers. Without a wrapper override, delivery:

- skips the source peer;
- respects a target passed to send;
- applies the legacy peer kind-prefix routing convention when the prefix names a ready peer;
- otherwise broadcasts to other ready peers.

A composition using `core.ncp.dispatch(log, route, true)` opts into
`route(env, peer, origin, index)`. The live and late-attachment scans pass
the original one-based log position, not a number in the filtered batch.
Without opt-in, `route` still receives three arguments. The index is not
added to the envelope or sent to the peer.

Wrappers may override from_plugin(envs) and to_plugin(envs). These callbacks are batched and side-effecting: they receive a list of envelopes and publish or deliver by calling engine bindings. Their return values are ignored.

## Replay

When a plugin completes ready, core.ncp replays prior bus-log events to that plugin wrapper so late attachers can rebuild state. Replay is a Lua framework behavior over the in-memory engine log; long-term session resume is owned by lua/libs/sessions.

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
there is no live session-switch request on NCP.

Plugin ingress attributes events to the sending peer. It does not reserve application kinds or police claimed sender names; the composition owns translation and actors own application correlation. Seeded originals retain their exact payloads and do not enter live dispatch.

## Errors and shutdown

Malformed JSON, invalid envelope type, event body that is not an object, unknown system kind, duplicate ready, and protocol-version mismatch produce direct error messages from the named composition to the source plugin. They do not enter the bus. A raising config hook is logged and its affected input dropped; it does not send an error reply.

Writer queues have no cap: a peer that reads slowly is never dropped or cut off; the engine logs how far behind it is (lines, bytes, the oldest line's age) and whether it is still reading. Frame admission does not bound serialization or value-construction allocations.

The engine reports what happens to a process only to the client that started it, never as bus rows. Lua receives these at `on_process_observation(observation)`, on its owner thread:

- `transport_error { peer, phase, reason }`: a framing, read or write fault on that process's pipes. `phase` is `read`, `write`, or `flush`; `reason.kind` is `invalid_utf8`, `read_io`, `write_io`, or `flush_io`. A pipe fault does not invent an exit.
- `exit { peer, outcome }`: the OS wait outcome, `clean_exit`, `exit_code` (with `code`), `signal` (with `signal`), `crash`, `spawn_failure`, or `unknown`. Every stdout line the process wrote before exiting has already reached Lua.

Rust does not parse tool, run or chat IDs. Reporting changes nothing: the engine closes a process's stdin only when asked (`nefor.engine.close_input(peer)`), and it stays up until a client sends an exit code (`nefor.engine.exit(code)`), even with no processes left. There is no NCP shutdown message: a plugin stops when its stdin reaches EOF, and may publish an ordinary plugin-authored goodbye event before exiting. The example agent stops on an unexpected exit or a stop request; see `examples/nefor-agent/runtime/shutdown.lua`.

For the example agent’s history-bearing requests and their actual admission points, see [Conversation frames](reference/conversation-frames.md).
