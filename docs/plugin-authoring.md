# Plugin authoring guide

A plugin is a program that nefor runs as a separate process. It knows nothing
about nefor: it reads lines on stdin and writes lines on stdout. A Lua actor in
the config owns it, carries messages between it and the bus, and decides what
the rest of nefor sees. Plugins never touch the bus themselves.

```text
other actors <-> bus <-> owning Lua actor <-> stdin/stdout <-> plugin process
```

[`protocol.md`](protocol.md) records the engine and executor behaviour in more
detail.

## The process

### Lines

Inside this repository every plugin speaks JSON lines: one JSON object per
line, in both directions. Stderr is for logging and never reaches the bus.

1. The plugin's first line on stdout is `{"ready":true}`, written once it can
   take work.
2. After that, it reads one input per line and writes one output per line.

Plugins whose owning actor forwards bus messages to them (MAG, tool-gate, the
providers) read each message with its sender and write bare message bodies:

```text
in:  {"from":"lead-workflow","body":{"kind":"example.request","id":"42","text":"hi"}}
out: {"kind":"example.result","id":"42","value":"done"}
```

The actor publishes each body under the plugin's name. A plugin that only
answers calls can use a request shape of its own instead; `git-worktree`, for
example, reads `{"id","operation","args"}` and writes `{"id","output"}` (see
[its README](../plugins/git-worktree/README.md)).

Each line stands on its own. A line the plugin cannot handle fails only that
line: report it (an error result carrying its `id`, or a message on stderr) and
go on with the next one. The same holds on the Lua side.

There are no size limits on lines, in the engine or in the libraries.

Prefix the kinds a plugin writes with its name (`example.result`), so they do
not collide with other plugins' kinds.

### Command and environment

The config starts a program with its command and any callbacks it needs:

```lua
local child = assert(nefor.spawn {
  command = { "cat" },
  on_stdout = function(line) print(line) end,
  on_exit = function(code) print("cat exited", code) end,
})
assert(child:write("hello"))
assert(child:close())
```

A malformed command raises. Failure to start returns `nil, err`. Each call gets
its own handle even for the same binary. A write queues one line or returns
`nil, { code, message }`. Close queues EOF after earlier lines. To stop the
whole process group explicitly, call `child:kill()` before the child is reaped.
What a program writes goes only to the config that started it: `on_stdout` gets
its stdout and `on_stderr` its stderr, line by line. nefor never prints or logs
either of them. Without a callback the lines are gone, so give a program an
`on_stderr` if you want to know why it failed.
Each line callback runs separately; an error doesn't skip later lines.

The engine starts
`command[1]` directly with the remaining entries as arguments: no shell, no
per-plugin working directory or environment. Children inherit the engine's
working directory and environment, including the resolved `NEFOR_CONFIG_DIR`
and `NEFOR_DATA_DIR`. The plugin owns its command-line flags; nefor does not
interpret them.

When a plugin needs a shell, its own environment or a daemon, start it through
an explicit wrapper:

```lua
command = { "/bin/sh", "-c", "exec service --port \"$PORT\"" }
command = { "docker", "run", "--rm", "-i", "image:tag" }
```

On Unix each plugin leads its own process group.

### Stopping

A plugin runs until its stdin reaches EOF. It then finishes or abandons its
work, kills any child process groups it still holds, and exits. A plugin that
fails exits too: while it runs, the actors that asked it something keep waiting.
In a tokio program, read stdin on a thread of its own. The runtime can't end
while `tokio::io::stdin()` is blocked, so a panic would not end the process.
There is no shutdown message. The config closes a plugin's stdin with
`child:close()`. After both output streams drain, the executor calls
`on_exit(code)` (128 plus the signal number for a signal); it does not
restart the plugin or stop anything else.

## The owning actor

[`lua/libs/json-lines-plugin`](../lua/libs/json-lines-plugin/init.lua) builds
the actor spec for a JSON-lines plugin. It decodes each stdout line, calls
`on_ready` for `{"ready":true}` and `on_line` for every other object, and gives
back `send(value)`, which writes one object to the plugin's stdin. The actor
itself reads the bus in `receive_msg` and publishes what the plugin says:

```lua
local envelope = require("core.envelope")
local event = require("core.event")
local json_lines_plugin = require("libs.json-lines-plugin")

local name = "example"
local plugin
plugin = json_lines_plugin.new {
  name = name,
  command = { example_binary },
  -- Announce the plugin once it can take work, if other actors need to know.
  on_ready = function() envelope.emit_as(name, nil, { kind = name .. ".hello" }) end,
  -- Publish each body the plugin writes under its name.
  on_line = function(body) envelope.emit_as(name, nil, body) end,
  -- A line whose handler raised: answer its call so nobody waits forever.
  on_failed = function(id, message)
    envelope.emit_as(name, nil, { kind = name .. ".result", id = id, error = message })
  end,
  -- Forward the live bus messages the plugin reads, with their sender.
  receive_msg = function(entry)
    local ev = event.decode(entry)
    if ev and ev.kind == "example.request" then
      plugin.send { from = ev.decoded.from or "engine", body = ev.body }
    end
  end,
}
```

The config adds `plugin` to its actor list like any other actor spec.
`receive_msg` sees entries appended after the actor subscribes. It is the live
action path; saved-session rows are not sent to it or to the process.

An actor that needs to rebuild local state can also provide
`read_old(rows, saved_count)`. It receives the saved journal rows and the bus
prefix at the subscription cut in one ordered call, before `receive_msg` gets
later entries. `saved_count` gives the number of rows from the journal. Keep
this handler state-only: it must not invoke tools, write to the process, or
publish messages. Actors with no saved state to rebuild leave it out.

When `on_ready` or `on_line` raises, that line is logged and skipped, and the
rest of the batch is still handled. If the line had a string `id`,
`on_failed(id, message)` runs. Without one, the error is raised again after the
batch, so the person sees it.

Real actors to read:

- [`examples/nefor-agent/nodes/mag_process.lua`](../examples/nefor-agent/nodes/mag_process.lua):
  MAG, which reads bus messages as `{from, body}`;
- `git_worktree_actor_spec` in
  [`lua/libs/compositors/tools.lua`](../lua/libs/compositors/tools.lua):
  a plugin with its own request shape;
- [`lua/libs/compositors/provider.lua`](../lua/libs/compositors/provider.lua):
  model providers. [`plugins/openai`](../plugins/openai/README.md) and
  [`plugins/chatgpt`](../plugins/chatgpt/README.md) aren't processes the actor writes to, but
  Lua libraries with functions, which start their process themselves.

Underneath, `actor.spawn` in [`lua/core/actor.lua`](../lua/core/actor.lua)
starts the command and hands the process's stdout lines, as written, to the
spec’s `on_stdout(line)`. The handle is `spec.child`. A config that does not want JSON lines can write
that function itself.

For the tools and providers of the example agent, continue with
[the example provider and tool guide](../examples/nefor-agent/docs/providers-and-tools.md).
