# mock-plugin

A test/dev plugin that speaks JSON lines over stdio and drives its behaviour from a user-supplied Lua script. Use it to exercise the engine, a config or other plugins without shipping real functionality: the script decides what messages to write, what to do with incoming ones, and how to react to the lifecycle hooks.

## Usage

```
mock-plugin --script <path-to-lua-file> [--lua-root <dir>] [--name <name>]
```

`--name` is the name the plugin has on the bus, `mock-plugin` by default. A
config that runs two of them needs it.

`--lua-root <dir>` prepends `<dir>/?.lua;<dir>/?/init.lua` to the script's
`package.path`. Pointing it at Nefor's `lua/` tree lets a script build on
`require("libs.mock-provider")`, which impersonates an openai-compatible
provider and leaves every answer to the script's `respond(request)` behavior.

Example:

```
mock-plugin --script plugins/mock-plugin/scenarios/minimal.lua
```

The binary reads JSON lines on stdin, writes them on stdout, and logs to stderr. The script is loaded once, before the ready line, so syntax errors and top-level script faults end the process before it writes anything.

The plugin name is fixed as `mock-plugin` and exposed to Lua as `nefor.name`;
`nefor.emit` prefixes kinds with it.

## Wire

- The first line it writes is `{"ready":true}`, once the script has loaded.
- Each line it reads is `{"from": <sender>, "body": <message>}`; other top-level
  fields are ignored, and a line of another shape is logged and skipped.
- Each line it writes is one message body, with its `kind`.

There is no size limit on a line.

## Lua API

All entry points live under a global `nefor` table.

### Identity and state

| Entry         | Type   | Description                                                                                                |
| ------------- | ------ | ---------------------------------------------------------------------------------------------------------- |
| `nefor.name`  | string | The plugin's wire identity. Read-only.                                                                     |
| `nefor.state` | string | Current lifecycle state: `"loading"`, `"ready"`, or `"shutting_down"`. Reads always return the live value. |

### Handlers

All handlers are optional — a script with no handlers loads fine and does nothing.

| Entry                   | Description                                                                                                                                                                            |
| ----------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `nefor.on(kind, fn)`    | Register a handler for a specific event `kind`. The callback is called with `(body, env)` where `env` has `from` and `body`. `kind` is matched literally (e.g. `"mock-plugin.delta"`). |
| `nefor.on_any(fn)`      | Register a catch-all handler, called for every event after any specific `on` handler fires.                                                                                            |
| `nefor.on_ready(fn)`    | Called once, right after the ready line is written. Takes no args.                                                                                                                     |
| `nefor.on_shutdown(fn)` | Called once when stdin closes or a signal arrives. Takes no args. The plugin exits after the handler returns.                                                                          |

### Emitting events

| Entry                              | Description                                                                                                                                                                                                                                                                                                           |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `nefor.emit(sub_kind, body?)`      | Emit an event with `kind = "<nefor.name>.<sub_kind>"`. `body` is an optional table; if omitted, an empty body is used. **Error** if `body.kind` is already set (scripts must not bypass the host's prefix; use `emit_raw` if you really mean to). **Error** if emitted before the ready line, while the script loads. |
| `nefor.emit_raw(full_kind, body?)` | Emit with `body.kind = full_kind` verbatim — no prefixing. Useful for impersonating other plugins' event shapes in tests. Caveat: nothing stops you from sending malformed or namespace-colliding kinds; that's on you.                                                                                               |

Both emission functions raise in the calling coroutine when the body cannot be
encoded as JSON or the stdout writer has closed, so `pcall` can observe the
failure before the script continues. Success means the line was queued, not
written or received.

Unhandled hook/handler errors, including detached completion handler failures,
fail the plugin locally with nonzero exit. Writer closure is observed even when
stdin is idle. Terminal stdin UTF-8/I/O faults also end the plugin; a malformed
line is logged and skipped. The supervisor aborts and joins all
owned completion handlers before returning, and reaps completed task handles
continuously. This capability-loss policy leaves already accepted effects
unknown for the engine/application owner to reconcile; it is not pre-start
request rejection. Ordinary handlers remain ordered, while completion handlers
can yield concurrently for cancellation. Arbitrary non-yielding Lua can still
block its VM; this is not a script sandbox or preemptive execution limit.

### Utilities

| Entry             | Description                                                                                                                                                                                                                   |
| ----------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `nefor.sleep(ms)` | Async sleep. Must be called from inside an async handler context — i.e. from an `on`, `on_any`, `on_ready`, or `on_shutdown` callback. Calling it at script top level panics because the script isn't inside a coroutine yet. |
| `nefor.log(msg)`  | Write `msg` to stderr via `tracing::info!`. Never use Lua's `print` — it goes to stdout, which would corrupt the JSON lines.                                                                                                  |

## Lifecycle

1. **Script load.** The binary reads `--script` and executes it once with `nefor.state == "loading"`. Scripts use this phase to register handlers; emitting is an error here.
2. **Ready.** The binary writes `{"ready":true}`, `nefor.state` flips to `"ready"`, and the `on_ready` handler fires.
3. **Runtime.** For each incoming message, specific `on(kind)` handlers fire, then `on_any`. Scripts can emit freely.
4. **Shutdown.** When stdin closes or a signal arrives, `nefor.state` flips to `"shutting_down"`, `on_shutdown` fires, and the process exits 0.

## Bundled scenarios

Live under `scenarios/`:

- **`minimal.lua`** — The smallest useful scenario. Once ready, emits a single `mock-plugin.hello` message. When stdin closes, logs and exits. Good smoke test that the binary starts and talks.
- **`echo.lua`** — Subscribes to everything via `on_any`. For each message, emits a `mock-plugin.echo` message naming the original's `kind` and `from`. Skips its own echoes as a self-loop guard. Good for round-trip-delivery tests.
- **`cc-like.lua`** — Simulates a `mock-plugin`-style streaming response. Once ready, emits a sequence of `mock-plugin.delta` events (separated by `nefor.sleep`), then a terminal `mock-plugin.result`. Good for testing renderers or consumers of streamed output without needing to wire up the real LLM.

## Stdio discipline

- **stdout** carries the plugin's JSON lines — UTF-8, `\n`-terminated. Nothing else writes to it.
- **stderr** is the diagnostic channel — `tracing`'s default env filter is `info`. Set `RUST_LOG=debug` for more.
- **stdin** carries the incoming JSON lines. EOF on stdin is treated as shutdown.

## Quality

- `cargo build -p mock-plugin` clean.
- Focused unit and process integration tests cover the wire, large lines,
  cancellation during a stream, and supervisor teardown. Integration
  tests are in the registered `full-tests` target.
- `cargo clippy -p mock-plugin -- -D warnings` clean.
- No `unwrap()` / `expect()` outside tests.
