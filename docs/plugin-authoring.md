# Writing a plugin

A plugin is a folder with Lua that a config can load. The [mock provider](../plugins/mock/lua/mock/init.lua)
answers from a Lua function. The [example agent](../examples/nefor-agent/mock-provider/init.lua)
gives it a script so you can try the agent without an account.

A plugin can also start a separate program. This is useful for slow work, for a library in
another language or for something that shouldn't stop nefor when it crashes. The program
can stay independent of nefor. There are two common ways to write the Lua around it.

- **A library** with functions that a config calls, such as `model:ask(question, reply)`. It
  works in any config. [`plugins/openai`](../plugins/openai/lua/openai/init.lua) and
  [`plugins/chatgpt`](../plugins/chatgpt/lua/chatgpt/init.lua) are made this way.
- **An actor** that carries messages between the program and the bus. That is for a
  program that takes part in what goes on, such as [`tool-gate`](../plugins/tool-gate/README.md).

## The program

The programs of this repository read and write one JSON object per line:

1. The first line it writes is `{"ready":true}`, once it can work.
2. Then it reads a request per line and writes answers. A request has an `id`, and its answer
   has the same one, so that answers can come in any order.

```text
out: {"ready":true}
in:  {"id":"42","operation":"shout","args":{"text":"hi"}}
out: {"id":"42","output":"HI"}
```

What it should also do:

- **One bad line is one error.** It answers a request it can't handle with `{"id", "error"}`,
  reports a line it can't read on stderr, and goes on.
- **It ends when its stdin ends**, and first stops what it has started itself. There is no other
  signal to stop. In a tokio program, read stdin on a thread of its own: the runtime
  can't end while `tokio::io::stdin()` waits, so even a panic wouldn't end the process.
- **When it can't go on, it exits.** While it runs, whoever asked it something keeps waiting.
- **It doesn't know its neighbours.** What has to know that there is a chat or another plugin
  belongs in the Lua.

nefor starts it without a shell, in the folder nefor was started in. For a shell or a
container, say so:

```lua
command = { "/bin/sh", "-c", "exec service --port \"$PORT\"" }
command = { "docker", "run", "--rm", "-i", "image:tag" }
```

What nefor promises about lines, exits and stopping is in
[The bus and its processes](protocol.md#processes).

## The Lua of an actor

[`libs.json-lines-plugin`](../lua/libs/json-lines-plugin/init.lua) reads the lines. You say
what they mean:

```lua
local emit = require("core.envelope").emit_as
local event = require("core.event")
local json_lines_plugin = require("libs.json-lines-plugin")

local shouter
shouter = json_lines_plugin.new {
  name = "shouter",
  command = { NEFOR_CONFIG_DIR .. "/shouter" },
  on_ready = function() end, -- a place to tell the others on the bus, if they wait for it
  on_line = function(answer)
    emit("shouter", nil, { kind = "shouter.result", id = answer.id, text = answer.output, error = answer.error })
  end,
  on_failed = function(id, message) -- `on_line` raised an error for the answer with this id
    emit("shouter", nil, { kind = "shouter.result", id = id, error = message })
  end,
  receive_msg = function(entry)
    local message = event.decode(entry)
    if message and message.kind == "shouter.request" then
      shouter.send { id = message.body.id, operation = "shout", args = { text = message.body.text } }
    end
  end,
}

require("core.actor").spawn(shouter)
```

Begin the kinds of your messages with the name of the plugin, so that they can't be confused
with somebody else's.

Keep each plugin's vocabulary independent and translate at the boundary in Lua (see
[plugin principles](../plugins/README.md#principles)). Existing plugins `mag` and
`tool-gate` still pass whole bus messages `{"from", "body"}` directly—treat that as
legacy behavior pending refactor, not a pattern to copy.

## Shipping it

Put the program and the Lua into one folder, with the Lua in `lua/<name>/init.lua`. Then
[`nefor-pm`](config.md#more-than-one-file) can fetch and build it, and `require` finds it. In
this repository plugins live in [`plugins/`](../plugins/README.md).

A tool for a model needs no plugin of its own: see
[`tools.lua`](../examples/nefor-agent/tools.lua) of the example agent.
