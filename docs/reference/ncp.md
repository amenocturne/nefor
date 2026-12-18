# Nefor Composition Protocol reference

NCP is a convention implemented by configs and plugins. The engine is a pure string bus and is unaware of NCP envelopes or semantics. It is version-specific behavior, not yet a frozen external standard. Runtime code and focused tests are authoritative; [`docs/protocol.md`](../protocol.md) remains the detailed live behavior document.

NCP connects subprocesses. Lua actors and MAG actors are different in-process abstractions and do not perform the NCP handshake.

## Transport

A plugin is an OS subprocess whose stdin and stdout carry one complete JSON value per line. Stdout is bus traffic; stderr is logging.

The engine starts `command[0]` directly and passes the remaining strings as argv. It does not invoke a shell, provide per-plugin cwd/environment maps, discover a plugin directory, inspect manifests, or attach installation provenance. Children inherit the engine cwd and environment, including resolved `NEFOR_CONFIG_DIR` and `NEFOR_DATA_DIR`. Executable and immutable-runtime resolution—including packaged offline closure—is owned by Lua/distribution code. Use an explicit wrapper for shell features, environment setup, another cwd, supervision, or daemon bridging.

There is no NCP shutdown message. A plugin stops when its stdin reaches EOF. The engine reports each process exit to Lua at `on_process_observation`, after the process's final stdout; reporting does not stop anything. The config closes a plugin's stdin with `nefor.engine.close_input(peer)` and ends the engine with `nefor.engine.exit(code)`.

## Authored and delivered forms

Canonical plugin-authored lines omit transport identity:

```json
{"type":"system","body":{"kind":"ready","protocol_version":"0.1"}}
{"type":"event","body":{"kind":"example.event","value":1}}
```

A delivered bus envelope includes identity and time:

```json
{
  "type": "event",
  "from": "example",
  "ts": "...",
  "body": { "kind": "example.event", "value": 1 }
}
```

Current Lua accepts a plugin-supplied `from` on event lines for compatibility. Plugins must not rely on spoofing or overriding connection identity. The Rust protocol codec is intentionally stricter and rejects authored `from`/`ts`.

Event bodies must be JSON objects. The Rust engine treats them as strings; Lua NCP owns current envelope validation and routing semantics.

## Handshake

A plugin sends system `ready` with `protocol_version: "0.1"`. Lua replies directly with a timestamped `ready_ok` from the composition’s declared protocol name, without an engine version. Events before readiness, duplicate readiness, and version mismatch produce direct error replies. Extra ready fields are currently tolerated. No ready timeout is shipped.

System messages are framework traffic. Ordinary plugin speech uses `type: "event"`.

## Publication and delivery

`nefor.engine.send(payload, target?)` publishes an entry to the in-memory bus log and causes Lua dispatch. `nefor.engine.deliver(peer, payload)` writes directly to one peer without publishing history. `deliver_batch(peer, payloads)` does the same for a finite ordered replay/restoration batch.

Default routing considers ready wrappers and then:

1. skips the source peer;
2. respects an explicit `send` target;
3. applies the legacy `<ready-peer>.` kind-prefix convention;
4. otherwise broadcasts to other ready peers.

A wrapper can still transform, drop, or replace a delivery. Publication therefore does not imply every plugin receives the entry.

Writer queues have no cap and never drop a line; a slow reader is reported, not cut off. `deliver_batch` preserves a batch's ordering relative to earlier/later writes and close.

## Replay

Long-term persistence and resume are owned by Lua session actors. Direct deliveries are not bus history and are not replayed.

## Config wrapper API

A config connects a plugin through the actor that owns it, with `actor.spawn` from [`lua/core/actor.lua`](../../lua/core/actor.lua): `from_plugin_lines(lines)` receives the plugin's stdout lines as written, and the actor writes to the plugin with `nefor.engine.deliver`.

Higher-level naming and request/response conventions belong to the [plugin authoring guide](../plugin-authoring.md).

## Evidence

- live behavior: [`docs/protocol.md`](../protocol.md)
- Lua framework: [`lua/core/actor.lua`](../../lua/core/actor.lua)
- engine transport: `engine/src/bus/`

For authoring and operational patterns, continue with [Plugin authoring](../plugin-authoring.md).
