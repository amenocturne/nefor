# nefor-lua-executor

Hosts the Lua 5.4 runtime, connects to `nefor-engine`, installs the `nefor`
table ([`lua/meta/nefor.lua`](../lua/meta/nefor.lua)) and runs the config's
`init.lua`.

## Principles

**Expose general host capabilities, never application protocols.** Like
Neovim's runtime API, the executor is the right home for OS, process, timer,
socket, filesystem and codec primitives (such as `nefor.json` and `nefor.fs`)
that make Lua configs ergonomic and safe without every config reinventing them.

Keep application and library conventions out of the executor—it must not know
about chats, models, tools, workflows or specific bus envelope schemas such as
`body.kind`. Where an external library forces `unsafe` (such as `mlua`'s
`StdLib::ALL`), contain it in a minimal safe wrapper and cite the rule in a
`// SAFETY:` comment.
