<h1 align="center">nefor</h1>

<p align="center"><i>Hyperextensible runtime for composing tools, plugins, and interfaces in Lua.</i></p>

Most programs let you change the parts their authors thought of. nefor is the other way
round: a small engine that starts programs and carries lines between them, and an `init.lua`
of yours that decides everything else. Think of Neovim without the editor.

The bundled agent is one application. You can use the shipped libraries, replace
individual parts or skip them entirely. You don’t need a model to use nefor.

```lua
local json = nefor.json

nefor.bus.on_entry(function(entry)
  local message = json.decode(entry.payload)
  print(message.from .. ": " .. message.text)
end)

local sort = nefor.spawn {
  command = { "sort" },
  on_stdout = function(line)
    nefor.engine.send(json.encode { from = "sort", text = line })
  end,
}
sort:write("Vera")
sort:write("Anna")
sort:close()
```

nefor knows nothing about AI. What comes with it does: model providers, tools, approvals,
sessions, a terminal interface and a language for workflows are plugins and Lua libraries,
and `examples/nefor-agent` is a coding agent put together from them. Use it as it is, change
it, or build something without a model in it.

## Try it

You need [Rust](https://rustup.rs), [Bun](https://bun.sh), [Just](https://just.systems) and
a C compiler. Run these from the checkout. You need no installed nefor or model account.

At the Last Laugh the password is `swordfish`. The doorman also lets you in with
`swordfishing`. See if the reviewer catches the mistake.

```sh
just run-example 03-workshop
```

[Start at the beginning](examples/README.md) with a room and a parrot, or take the
reviewer's chair with `just run-example 03-workshop you`.

For the [full coding agent](examples/nefor-agent/README.md), run
`just run-example nefor-agent`. It uses a scripted model until you choose a real one.

To install the agent and the `nefor` command, run `just install all` or see
[Installation](examples/nefor-agent/docs/installation.md).

## Read

To write a config:

- [Writing a config](docs/config.md): start here.
- [`lua/meta/nefor.lua`](lua/meta/nefor.lua): every function of the `nefor` table.
- [Lua libraries](lua/README.md) and [plugins](plugins/README.md): what you can build with.
- [Writing a plugin](docs/plugin-authoring.md): when you need a program of your own.
- [Workflows in MAG](plugins/mag/docs/workflows/README.md) shows how to give work to several agents.
  The language itself has [its own repository](https://github.com/amenocturne/mag).

To use the agent:

- [The example agent](examples/nefor-agent/README.md): start, configure and use it.
- [CLI reference](docs/reference/cli.md): `nefor`, `nefor exec` and their options.

To change nefor:

- [The Zen of Nefor](docs/zen.md) and [design principles](docs/principles.md): shared rules across the codebase.
- Component-specific principles live beside the code in [engine](engine/README.md#principles), [executor](executor/README.md#principles), [wrapper](wrapper/README.md#principles), [lua](lua/README.md#principles), [plugins](plugins/README.md#principles) and [examples](examples/README.md#principles).
- [Developing Nefor](docs/development.md) and [commands](docs/commands.md): conventions, checks and releases.
- [Architecture](docs/architecture.md): the parts and the way through them.
- [The bus and its processes](docs/protocol.md): what the engine promises.
- [Tests](docs/testing.md), and [building and packaging](docs/source-install.md).
- [Glossary](docs/glossary.md): words that mean something particular here.

`just` lists the commands, and `just test` those of a group.

## License

Do whatever you want, i.e. [MIT](./LICENSE).
