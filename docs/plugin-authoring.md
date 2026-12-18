# Plugin authoring guide

This guide covers plugins that speak NCP JSON Lines with a Lua composition. The engine carries lines without requiring NCP. This guide separates that process contract from the Lua wrapper API used by configuration authors. The concise wire reference is [`reference/ncp.md`](reference/ncp.md); [`protocol.md`](protocol.md) records detailed current implementation behavior. Neither is a frozen cross-version conformance specification.

## Independent process contract

### Command and environment

The composition assigns the plugin's connection name and command:

```lua
nefor.plugins.spawn {
  name = "example-provider",
  command = { "/absolute/path/example-provider", "--model", "small" },
}
```

Names should be lowercase alphanumeric with hyphens. Avoid dots because event kinds use `<plugin-name>.` prefixes.

The engine starts `command[0]` directly with the remaining entries as argv. It does not invoke a shell, manage per-plugin cwd/env maps, discover a plugin directory, inspect a manifest, or attach installation provenance. Children inherit the engine process cwd and environment. Resolved `NEFOR_CONFIG_DIR` and `NEFOR_DATA_DIR` are exported before spawn. Executable and immutable-runtime resolution—including packaged offline closure—belongs to the Lua composition and distribution.

A plugin owns its CLI and settings schema. The engine validates the composition's `name` and non-empty command strings; it does not interpret plugin flags. Use an explicit shell/wrapper when custom environment, cwd, shell expansion, supervision, or a daemon bridge is required.

On Unix, subprocess plugins lead isolated process groups so shutdown can terminate their complete descendant trees. A plugin that directly owns the controlling terminal must declare that capability explicitly:

```lua
nefor.plugins.spawn {
  name = "terminal-ui",
  command = { bin("terminal-ui") },
  terminal = "foreground",
}
```

The engine gives that process group foreground terminal authority for its lifetime and restores the prior foreground group when it exits. Ordinary plugins remain detached from terminal foreground semantics.

### JSON Lines and handshake

Stdout contains one complete JSON value per line. Stderr is logging. The canonical startup exchange is:

```json
{ "type": "system", "body": { "kind": "ready", "protocol_version": "0.1" } }
```

After direct `ready_ok`, publish events:

```json
{"type":"event","body":{"kind":"example-provider.hello","version":"1.0.0"}}
{"type":"event","body":{"kind":"example-provider.result","request_id":"42","value":"done"}}
```

Plugin-authored lines should omit `from` and `ts`; delivered bus envelopes add them. Current Lua accepts authored `from` for compatibility, but it is not an authority model and canonical Rust codecs reject that form. Never depend on spoofing connection identity.

Events before readiness, duplicate readiness, malformed envelopes, and protocol-version mismatch receive direct errors. There is no shipped ready timeout.

### Kinds and higher-level contracts

Prefix event kinds with the plugin name to avoid global collisions. NCP does not define provider, tool, request/response, or state schemas. Declare the minimum higher-level shapes the plugin consumes and emits, and keep peer selection in composition/CLI arguments rather than hard-coding another binary.

Optional ecosystem conventions include:

- `<name>.hello`, `.goodbye`, `.heartbeat`, and `.manifest` events;
- unique `request_id` plus exact response `in_reply_to`;
- advisory `body.to`.

These are ordinary event data. NCP does not enforce them, and `body.to` is not a routing primitive. Actual delivery may already be narrowed by explicit target, self-skip, ready-peer prefix, or wrappers.

### Lifecycle

A plugin runs until its stdin reaches EOF, then finishes or abandons its work,
kills any job process groups it still holds, and exits. There is no shutdown
message. The engine reports the plugin's exit only to the config, at
`on_process_observation`, after the plugin's last stdout lines; it does not
close other peers or decide which processes are essential. The config closes a
plugin's stdin with `nefor.engine.close_input(peer)` and ends the engine with
`nefor.engine.exit(code)`.

A plugin may publish a namespaced goodbye event before exiting.

For restart/backoff, use an external supervisor or explicit wrapper. For a long-running daemon, spawn a small stdio bridge per engine session. Containers work when attached to stdin/stdout, for example:

```lua
nefor.plugins.spawn {
  name = "sandboxed-tool",
  command = { "docker", "run", "--rm", "-i", "image:tag" },
}
```

## Config wrapper API

A config connects a plugin through the actor that owns it, with `actor.spawn` from [`lua/core/actor.lua`](../lua/core/actor.lua): `from_plugin_lines(lines)` receives the plugin's stdout lines as written, and the actor writes to the plugin with `nefor.engine.deliver`. [`lua/libs/json-lines-plugin`](../lua/libs/json-lines-plugin/init.lua) builds such an actor for a plugin that speaks JSON lines.

`nefor.engine.send` publishes bus history. `deliver` writes directly without publishing. `deliver_batch` writes an ordered batch whole. No delivery path drops lines: writer queues have no cap.

Use [`lua/libs/compositors/provider.lua`](../lua/libs/compositors/provider.lua) as the production example for provider translation and [agent example customization](../examples/nefor-agent/docs/customization.md) for supported compositor seams. Broker invocation helpers, `dispatch`, reset/test hooks, underscored actor fields, and MAG kernel factories are internal APIs.

## Operational wrappers

Shell features must be explicit:

```lua
nefor.plugins.spawn {
  name = "service",
  command = { "/bin/sh", "-c", "exec service --port \"$PORT\"" },
}
```

For secrets or environment setup, prefer a narrowly scoped launcher script that exports the values and `exec`s the real plugin. On Windows, invoke `cmd.exe /c` or PowerShell explicitly. Nefor itself makes no implicit shell choice.

For tool-specific integration, continue with [the example provider and tool guide](../examples/nefor-agent/docs/providers-and-tools.md).
