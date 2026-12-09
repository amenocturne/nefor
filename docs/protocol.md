# Current protocol

This document describes the protocol behavior shipped by the current Nefor Lua/plugin convention. It is not a frozen conformance spec.

## Boundary

The engine is a process spawner, raw line router, and Lua host. It does not parse NCP envelopes for routing, own sessions, choose a session root, or write an on-disk session log. The active composition selects the session root and wires persistence/resume through `lua/libs/sessions`. Plugin lines enter Lua through `core.ncp`; Lua decides whether a line is handshake traffic, a bus event, a direct delivery, or a dropped/error case.

Rust code still shares protocol-adjacent newtypes such as plugin names and timestamps, and Rust plugins may use nefor-protocol codecs. The shipped engine bus semantics are Lua-owned.

## Transport

Plugins are OS processes connected over stdin/stdout. Stdout lines from a plugin are complete JSON values encoded as JSON Lines. Stderr is logging, not bus traffic.

The runner starts `command[0]` directly with `std::process::Command`; it does not invoke a shell, set per-plugin cwd, manage per-plugin env maps, discover a plugin directory, inspect distribution inventory, or attach installation provenance. Children inherit the engine process cwd and environment. The engine exports resolved `NEFOR_CONFIG_DIR` and `NEFOR_DATA_DIR` before spawning. Lua registers the exact executable command; Lua/distribution code owns executable and immutable-runtime resolution, including packaged offline closure.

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

- nefor.engine.send(payload, target?) publishes a Step entry to the in-memory bus log. The broker drain invokes Lua dispatch for the new tail.
- `nefor.engine.try_send(payload, target?)` uses the same publication path and returns `true, nil` on success or `nil, { code, message }` on admission rejection. `code` is `invalid_framing` or `frame_too_large`; `message` is the broker’s diagnostic string. Invalid Lua arguments still raise.
- `nefor.engine.try_send_indexed(payload, target?)` opts into an append receipt. It returns `index, nil` on success or the same `nil, { code, message }` on rejection. `index` is the one-based position assigned by the broker when appending, including any seeded prefix and intervening rows. It identifies an occurrence only within this in-memory log, not a delivery, a saved journal position, or an application sequence.
- `nefor.engine.check_frame(payload)` checks the same framing and size without publishing, delivering, or writing to the bus log. It returns the same success or error values as `try_send`; it does not reserve delivery capacity.
- nefor.engine.deliver(peer, payload) writes one line to one peer stdin without appending a bus-log entry.
- nefor.engine.deliver_batch(peer, payloads) writes a finite ordered batch to one peer without appending bus-log entries. Earlier deliveries drain first; later deliveries and connection close cannot overtake the batch.

All six bindings normalize one optional final LF and reject remaining literal LF. The maximum is `16 * 1024 * 1024` UTF-8 wire bytes, including the one emitted LF. JSON-escaped `\\n` remains ordinary content; the engine does not parse JSON for admission. Rejected sends publish nothing. `deliver_batch` validates every member before any enqueue: a later invalid member admits none. Atomic admission is not atomic writing, peer consumption, callback effects, or execution.

Except for `try_send`, `try_send_indexed`, and `check_frame`, these bindings raise admission/enqueue errors usable with `pcall`. `nefor.engine.error_kind(err)` classifies the caught error as `frame_too_large`, `invalid_framing`, `unavailable`, or `writer_closed` (nil for other errors). A missing or disconnected delivery target is an error, not acknowledged loss. All three send bindings are publication, not delivery acknowledgements: the optional target is routing metadata consumed by Lua, and may identify an in-VM actor.

Rust SDK producers use `nefor_plugin_sdk::checked_send(&sender, message).await`, returning typed `TransportError::FrameTooLarge { bytes, limit_bytes }`, `InvalidFraming`, or `WriterClosed` before enqueue. Producers own small correlated rejection responses; the transport does not infer application IDs. Successful enqueue does not promise OS write or peer consumption. The stdout writer defensively closes on unchecked invalid sends. The bounded stdin reader ends after one size, invalid-UTF-8, or I/O error, without interpreting the oversized remainder as a new frame. A final unterminated EOF frame is still accepted. Malformed bounded JSON is a parse error, not transport death; readiness ignores parse errors but returns terminal transport faults.

`nefor.bus.on_event(pattern, handler)` reads matching entries from the start of the canonical log and then follows its tail. It calls `handler(entry, before_attachment)`: the second argument is true for entries already appended when that handler registered, whether or not they had been delivered yet. `core.actor` passes the same argument to `receive_msg`. It is local to that subscription, not a wire field or an indication that the entry came from a saved session. Stateful subscribers can still consume startup announcements and recorded facts during catch-up; subscribers that execute requests use the cutoff to avoid admitting earlier commands as new work.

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

Exceeding the ordinary live writer-queue cap fails the affected transport instead of evicting old lines and continuing. Queued deliveries to that peer may not reach it. No application correlation is inferred from undelivered payloads; accepted effects may be unknown at the affected capability scope. Finite replay batches do not count toward the live cap and preserve FIFO order on a healthy transport. The upstream writer channel and bus log remain unbounded: the internal live queue cap is not a global memory bound. Frame admission likewise does not bound serialization or value-construction allocations.

A framing/read/write/flush fault makes only the failing connection unavailable, closes its I/O tasks, and emits exactly one `engine.plugin_transport_failed { plugin, phase, reason }` before requesting process termination. `phase` is `read`, `write`, or `flush`; `reason.kind` is `frame_too_large`, `invalid_utf8`, `read_io`, `write_io`, or `flush_io`. Teardown may cancel a pending write, but if the writer has already detected a fault, EOF and forced deadlines preserve its failure report. Writer queues have no cap: a peer that reads slowly is never dropped or cut off; the Engine logs how far behind it is (lines, bytes, the oldest line's age) and whether it is still reading. Oversize includes `reason.limit_bytes`. Rust does not parse tool/run/chat IDs. An idle broker still advances the local 2000ms close grace, then forcibly reclaims the runner-owned process group if necessary. In-memory transports produce no invented process fact.

The eventual OS outcome remains a distinct `engine.plugin_process_terminated` fact: `clean_exit`, `exit_code` (with `code`), `signal` (with `signal`), `crash`, `spawn_failure`, or `unknown`. Pending I/O notices are retained before OS accounting, so a transport fault precedes that process fact and never overwrites its actual outcome. Natural exit need not invent a transport fault. Transport teardown does not itself command global shutdown.

The engine does not synthesize an NCP shutdown system message. Rust reports one `engine.plugin_process_terminated` lifecycle fact for each spawned process termination, carrying the composition-assigned plugin identity and a typed outcome. Reporting the fact does not itself initiate shutdown. Lua composition decides whether and when to call `nefor.engine.shutdown { code, reason, grace_ms }`; the first request owns the shutdown fields and the single cooperative grace window. The example agent interactive composition requests shutdown with `grace_ms = 2000` for every termination fact, preserving its cascade behavior; its CLI leaves request-terminal and persistence-flush teardown to the frontend owner. Plugins that want to announce departure may publish an ordinary plugin-authored goodbye event before exiting.

For the example agent’s history-bearing requests and their actual admission points, see [Conversation frames](reference/conversation-frames.md).
