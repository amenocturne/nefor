# The example agent

A coding agent made with nefor: a chat in the terminal, or `nefor exec` for scripts. It is
one config, and yours to change once you copy it.

## Start it

From a checkout of nefor:

```sh
just run-example nefor-agent
just run-example nefor-agent exec --one-shot 'Hello'
```

This builds what has changed and keeps its data in `~/.local/share/nefor-example`, away
from an installed agent. Changes in Lua and MAG files take effect at the next start.

To install it, see [Installation](docs/installation.md).

The [mock model](mock-provider/init.lua) follows a script and needs no account. Try
`read readme` in the chat to see a file call and its answer. Then try
`summarize octopuses and lighthouses`. Watch the Workflows sidebar. When the
`MAG` row for `octo-lighthouse` appears, press `Tab`, select that row with the
arrow keys and press `Space` to follow the run. Press `q` and then `Tab` to
return to the prompt. The result stays in the chat after the row disappears.

[Choose a real one](docs/configuration.md#models) when you have seen enough of it.

## Read

- [Using it](docs/using.md): the chat, sessions and workflows.
- [A review loop](mag/review/README.md) with an implementer, a reviewer and a check command.
- [Permissions](docs/permissions.md): what it may do without asking.
- [Configuration](docs/configuration.md): models, prompts, skills, tools.
- [CLI reference](../../docs/reference/cli.md): the options of `nefor` and `nefor exec`.

To read the config itself, start with [`init.lua`](init.lua). To change something, start with
[`config/settings.lua`](config/settings.lua): it holds most choices and names the files for
the rest.
