# mock-plugin

A test/dev NCP peer plugin. Speaks the [current NCP behavior](../../docs/protocol.md) over stdio and drives its behaviour from a user-supplied Lua script. Use it to exercise the engine or other plugins without having to ship real functionality: the script decides what events to emit, what to do with incoming events, and how to react to the lifecycle hooks.

## Usage

```
mock-plugin --script <path-to-lua-file> [--lua-root <dir>]
```

`--lua-root <dir>` prepends `<dir>/?.lua;<dir>/?/init.lua` to the script's
`package.path`. Pointing it at Nefor's `lua/` tree lets a script build on
`require("libs.mock-provider")`, which impersonates an openai-compatible
provider and leaves every answer to the script's `respond(request)` behavior.

Example:

```
mock-plugin --script plugins/mock-plugin/scenarios/minimal.lua
```

The binary reads its stdin / writes its stdout as the NCP channel, and logs to stderr. The script is loaded once, before the handshake, so syntax errors and top-level script faults surface immediately without ever opening the wire.

The plugin name is fixed as `mock-plugin` and exposed to Lua as `nefor.name`.
Register the process under the same wire identity so handled and emitted event
kinds keep the `mock-plugin.*` prefix.

## Lua API

All entry points live under a global `nefor` table.

### Identity and state

| Entry         | Type   | Description                                                                                                          |
| ------------- | ------ | -------------------------------------------------------------------------------------------------------------------- |
| `nefor.name`  | string | The plugin's wire identity. Read-only.                                                                               |
| `nefor.state` | string | Current lifecycle state: `"awaiting_ready_ok"`, `"ready"`, or `"shutting_down"`. Reads always return the live value. |

### Handlers

All handlers are optional — a script with no handlers loads fine and does nothing.

| Entry                   | Description                                                                                                                                                                                                               |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `nefor.on(kind, fn)`    | Register a handler for a specific event `kind`. The callback is called with `(body_table, envelope_table)` where `envelope_table` has `type`, `from`, and `ts`. `kind` is matched literally (e.g. `"mock-plugin.delta"`). |
| `nefor.on_any(fn)`      | Register a catch-all handler, called for every event after any specific `on` handler fires.                                                                                                                               |
| `nefor.on_ready_ok(fn)` | Called once, immediately after the composition's `ready_ok` arrives. Takes no args.                                                                                                                                            |
| `nefor.on_shutdown(fn)` | Called once when the engine asks us to shut down (or stdin closes, or a signal arrives). Takes no args. The plugin exits after the handler returns.                                                                       |

### Emitting events

| Entry                              | Description                                                                                                                                                                                                                                                                                       |
| ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `nefor.emit(sub_kind, body?)`      | Emit an event with `kind = "<nefor.name>.<sub_kind>"`. `body` is an optional table; if omitted, an empty body is used. **Error** if `body.kind` is already set (scripts must not bypass the host's prefix; use `emit_raw` if you really mean to). **Error** if emitted before `ready_ok` arrives. |
| `nefor.emit_raw(full_kind, body?)` | Emit with `body.kind = full_kind` verbatim — no prefixing. Useful for impersonating other plugins' event shapes in tests. Caveat: nothing stops you from sending malformed or namespace-colliding kinds; that's on you.                                                                           |

Both emission functions use checked wire admission (16 MiB including the final
LF). They raise in the calling coroutine before enqueue on rejection, so `pcall`
can observe the failure before the script continues. Success means enqueue
admission only, not writing, receipt, or request acceptance. `emit_raw` bypasses
only kind prefixing, **not** framing validation; deliberately malformed/oversized
peer output belongs in test-only raw stdout fixtures, not this API.

`nefor.emission_error_kind(error)` classifies an emission error returned by
`pcall` as `"frame_too_large"`, `"invalid_framing"`, or `"writer_closed"`; it
returns nil for other errors (including Lua-to-JSON encoding errors). Diagnostics
are constant and do not include the rejected body. Scripts that actually own an
invocation correlation may catch admission/encoding rejection, stop its output,
send one small existing correlated terminal error, release script-owned pending
state, and handle later requests. Earlier effects may already have occurred.
The host never derives invocation identity from arbitrary `id` or `kind` fields,
never fabricates a `tool.result`, and never retries rejected work. A failed
fallback must escape; writer closure cannot deliver a fallback.

Unhandled hook/handler errors, including detached completion handler failures,
fail the plugin locally with nonzero exit. Writer closure is observed even when
stdin is idle. Terminal stdin framing/UTF-8/I/O faults also end the plugin;
bounded malformed JSON remains parse noise. The supervisor aborts and joins all
owned completion handlers before returning, and reaps completed task handles
continuously. This capability-loss policy leaves already accepted effects
unknown for the engine/application owner to reconcile; it is not pre-start
request rejection. Ordinary handlers remain ordered, while completion handlers
can yield concurrently for cancellation. Arbitrary non-yielding Lua can still
block its VM; this is not a script sandbox or preemptive execution limit.

### Utilities

| Entry             | Description                                                                                                                                                                                                                      |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `nefor.sleep(ms)` | Async sleep. Must be called from inside an async handler context — i.e. from an `on`, `on_any`, `on_ready_ok`, or `on_shutdown` callback. Calling it at script top level panics because the script isn't inside a coroutine yet. |
| `nefor.log(msg)`  | Write `msg` to stderr via `tracing::info!`. Never use Lua's `print` — it goes to stdout, which would corrupt the NCP stream.                                                                                                     |

## Handshake and lifecycle

1. **Script load.** The binary reads `--script` and executes it once with `nefor.state == "awaiting_ready_ok"`. Scripts use this phase to register handlers; emitting is an error here.
2. **Ready.** The binary sends `{type: "system", body: {kind: "ready", protocol_version: "0.1"}}` and waits for `ready_ok`.
3. **Ready_ok.** `nefor.state` flips to `"ready"`. The `on_ready_ok` handler fires.
4. **Runtime.** For each incoming event envelope, specific `on(kind)` handlers fire, then `on_any`. Scripts can emit events freely.
5. **Shutdown.** When the engine sends `shutdown`, stdin closes, or a signal arrives, `nefor.state` flips to `"shutting_down"`, `on_shutdown` fires, and the process exits 0.

## Bundled scenarios

Live under `scenarios/`:

- **`minimal.lua`** — The smallest useful scenario. On `ready_ok`, emits a single `mock-plugin.hello` event. On `shutdown`, logs and exits. Good smoke test that the binary and your engine handshake cleanly.
- **`echo.lua`** — Subscribes to everything via `on_any`. For each event, emits a `mock-plugin.echo` event naming the original's `kind` and `from`. Skips its own echoes as a self-loop guard. Good for round-trip-delivery tests.
- **`cc-like.lua`** — Simulates a `mock-plugin`-style streaming response. On `ready_ok`, emits a sequence of `mock-plugin.delta` events (separated by `nefor.sleep`), then a terminal `mock-plugin.result`. Good for testing renderers or consumers of streamed output without needing to wire up the real LLM.

## Stdio discipline

- **stdout** is the NCP channel — JSON Lines, UTF-8, `\n`-terminated. Nothing else writes to it.
- **stderr** is the diagnostic channel — `tracing`'s default env filter is `info`. Set `RUST_LOG=debug` for more.
- **stdin** is the inbound NCP channel. EOF on stdin is treated as shutdown.

## Quality

- `cargo build -p mock-plugin` clean.
- Focused unit and process integration tests cover checked admission, script-owned
  correlated fallback, subsequent requests, and supervisor teardown. Integration
  tests are in the registered `full-tests` target.
- `cargo clippy -p mock-plugin -- -D warnings` clean.
- No `unwrap()` / `expect()` outside tests.
