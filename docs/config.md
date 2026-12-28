# Writing a config

A config is a folder with an `init.lua`. nefor runs that file, and the file does everything
else: it starts programs, listens to what they say and decides what happens next. nefor has
no settings of its own, so there is no default that you would have to turn off.

You need to know Lua. If you don't, [Learn Lua in Y minutes](https://learnxinyminutes.com/lua/)
is enough for this page.

## A small one

This config lets `sort` put two names in order:

```lua
local json = nefor.json

-- Whatever is put on the bus comes back here, in order.
nefor.bus.on_entry(function(entry)
  local message = json.decode(entry.payload)
  print(message.from .. ": " .. message.text)
end)

local function say(from, text)
  nefor.engine.send(json.encode { from = from, text = text })
end

local sort = assert(nefor.spawn {
  command = { "sort" },
  on_stdout = function(line) say("sort", line) end,
  on_stderr = function(line) print("sort complains: " .. line) end,
  on_exit = function(code)
    print("sort ended with " .. code)
    nefor.engine.exit(0)
  end,
})

say("init.lua", "two names, please")
sort:write("Vera")
sort:write("Anna")
sort:close()
```

```text
init.lua: two names, please
sort: Anna
sort: Vera
sort ended with 0
```

There are two ways for text to travel, and they have nothing to do with each other:

- **Between the config and a program.** `nefor.spawn` starts the program and gives you its
  stdin; its output comes to your functions, line by line. Nobody else sees any of it.
- **On the bus.** `nefor.engine.send` appends one line to a list that the engine orders, and
  every function that listens gets it, in the same order. The bus is how parts of a config
  talk without knowing each other. A config with one part doesn't need it.

`init.lua` runs to its end first; the functions you gave to nefor are called after that, one
at a time. nefor then keeps running until something calls `nefor.engine.exit(code)`.

Everything the `nefor` table offers is listed in
[`lua/meta/nefor.lua`](../lua/meta/nefor.lua), with a line about each function.
[`.luarc.json`](../.luarc.json) shows how to give that file to your editor for completion.

## Running it

From a checkout, `just run-example 01-room` builds nefor and runs the config in
`examples/01-room`. Any folder in `examples/` with an `init.lua` can run. Copy
`examples/01-room` to try something of your own.

Without `just`, name the engine, the Lua executor, your config and a folder for data. Both
folders are absolute paths, and what follows them comes to the config as
`nefor.runtime.argv`:

```sh
nefor-engine nefor-lua-executor "$HOME/my-config" "$HOME/my-data" some arguments
```

`just install all` puts these programs into `~/.local/share/nefor/bin`.

The `nefor` command is for a config with a screen, such as the example agent. It finds the
config by itself (`--config`, then `NEFOR_CONFIG_DIR`, then `~/.config/nefor`), keeps the
terminal and draws what the config sends. How a config talks to it is in the
[terminal library's README](../wrapper/tui/README.md), and its options are in the
[CLI reference](reference/cli.md).

If nothing seems to happen, look at stderr: errors in your functions are logged there, with
the place in the file. `RUST_LOG=info` shows more.

## More than one file

`require` looks beside `init.lua` first, so `require("doors")` loads `doors.lua` or
`doors/init.lua` from your config. `NEFOR_CONFIG_DIR` is the path of the folder, for files that
aren't Lua. `nefor.fs.data_root()` is the data folder; keep there what the config writes.

nefor's own libraries are ordinary Lua files in [`lua/`](../lua/README.md). To use
them, put a nefor checkout on the path. `just run-example` sets `NEFOR_DEV_DIR` to yours:

```lua
local nefor_folder = os.getenv("NEFOR_DEV_DIR")
package.path = nefor_folder .. "/lua/?.lua;" .. nefor_folder .. "/lua/?/init.lua;" .. package.path
```

To download nefor and other plugins instead, use
[`nefor-pm`](../plugins/nefor-pm/lua/nefor-pm/init.lua).
[`examples/02-doorman/plugins.lua`](../examples/02-doorman/plugins.lua) shows how to get it. A plugin
is a line with the place where Git finds it and a `ref`, which is a tag, a commit or a branch:

```lua
{ "https://github.com/amenocturne/da", ref = "v0.3.0", build = build_da },
```

A start downloads and builds only what isn't installed with this `ref`. A branch stays where it was
when it was installed.

## Actors

A config grows into parts that each keep something and react to messages. The libraries call
such a part an actor. It names the messages it takes, and gets nothing else:

```lua
local actor = require("nefor.actor")
local message = require("nefor.message_type").new
local emit = require("core.envelope").emit_as

local greet = message("example.greet")

local greeter = assert(actor.define {
  name = "greeter",
  init = function() return { greeted = 0 } end,
  receive = {
    [greet] = function(state, body)
      state.greeted = state.greeted + 1
      print("Hello, " .. body.name .. ". You are number " .. state.greeted .. ".")
    end,
  },
})

local failure = actor.start { { greeter } }
assert(not failure, failure and failure.message)
require("core.actor").install()

emit("init.lua", nil, greet { name = "Vera" })
```

On the bus this message is the line

```json
{"type":"event","from":"init.lua","ts":"…","body":{"kind":"example.greet","name":"Vera"}}
```

The engine doesn't look inside. The form is an agreement between nefor's libraries:
`from` is who says it, and `kind` says what it is. The messages of the libraries are named
in the `*_protocol.lua` files in [`lua/nefor/`](../lua/nefor); that is the place to look up
what you can send and listen to.

An actor that raises an error doesn't take the others with it. The error is logged, and
`{ kind = "actor.handler_failed", message = … }` appears on the bus, for whoever wants to show it.
If the actor was handling a tool call or a request to a model, that fails with the error.

## Plugins, tools and models

A plugin gives your config Lua it can load. The [mock provider](../plugins/mock/lua/mock/init.lua)
works entirely in Lua. Other [plugins](../plugins/README.md) start a program to talk to a model,
work on files or run workflows. [Writing a plugin](plugin-authoring.md) explains both approaches.
The [wrapper](../wrapper/README.md) draws the terminal.

They are made to be combined into an agent, but a small config can use one alone.
[`examples/02-doorman/doormen/model.lua`](../examples/02-doorman/doormen/model.lua) asks a model a
question in 40 lines, with no agent around it.

## Three configs to read

- [`examples/01-room`](../examples/01-room/init.lua): programs that talk to each other. One file.
- [`examples/02-doorman`](../examples/02-doorman/init.lua): one part of the config is chosen by an
  argument, and may be a model.
- [`examples/nefor-agent`](../examples/nefor-agent/README.md): a complete coding agent with
  a screen, sessions, approvals and workflows. If you want an agent, copy it and
  [change it](../examples/nefor-agent/docs/configuration.md) rather than start from nothing.
