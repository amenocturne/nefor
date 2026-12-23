# Nefor agent example

This Lua configuration runs a terminal chat, a headless server or a single headless turn. It uses a scripted mock model by default, with no provider credentials. ChatGPT, OpenRouter, and Ollama are optional.

To read the configuration, start with [`init.lua`](init.lua). To change something, start with
[`config/settings.lua`](config/settings.lua): it holds most choices and names the files for the rest.

- [Installation](docs/installation.md) and [first run](docs/getting-started.md)
- [Configuration](docs/customization.md) and [provider selection](docs/providers-and-tools.md)
- [Permissions](docs/permissions.md), [sessions](docs/sessions.md), and [workflows](docs/workflows.md)
- [Distribution paths](docs/distribution.md) and [troubleshooting](docs/troubleshooting.md)

## Run from a checkout

From the checkout or worktree you want to run:

```sh
just run-example nefor-agent
```

Each launch incrementally builds the engine and plugins. Lua and MAG edits are picked up on
next startup without recompiling Rust.

The launcher defaults to `~/.local/share/nefor-example`, with `sessions/` and
`logs/` below it. Don't pass `--config`, `--data-dir`, or `--log-file` if you
want the launcher defaults. With the default mock configuration, try:

```sh
just run-example nefor-agent exec --one-shot 'launcher smoke check'
```

You can log in with `/login` after opting into ChatGPT. An existing login can
be linked manually via `~/.local/share/nefor-example/chatgpt-auth.json`; the
provider saves refreshed login data to the linked file without replacing the symlink.
