<h1 align="center">nefor</h1>

<p align="center"><i>Hyperextensible runtime for composing tools, plugins, and interfaces in Lua.</i></p>

Small core. User-owned config. Replaceable everything else.

Think Neovim as a runtime: a programmable core, process plugins, and a Lua
config you own. The engine spawns processes, routes lines, hosts Lua, and stamps
identity. Your `init.lua` decides what exists, how it talks, what gets
persisted, and which interface sits on top.

Nefor does not require LLMs. Models, scripts, tools, agents, orchestrators, and
plain interfaces are composable units when you wire them in. The bundled agent example
is one distribution, not the product boundary.

## Why

Most tools expose selected extension points. Eventually you hit the wall: this
part is configurable, that part is not.

Nefor moves the wall into Lua. Plugins are independent OS processes. Interfaces
are another composition. Routing, persistence, orchestration, approvals,
protocol semantics, session roots, and process-lifecycle policy live where you
can read and rewrite them. The engine executes the exact plugin commands Lua
registers; it has no plugin-directory discovery or installation-provenance
model.

The example proves the shape with a chat surface, providers, tool gates,
sessions, and a MAG-based agentic loop. MAG itself is a pure, namespaced typed
language; shipped libraries construct ordinary actor data, validate graphs,
and lower them to generic runtime artifacts. The lead composes work by writing
tiny MAG programs the runtime folds into live actor constellations. Keep it,
strip it down, or use it as a reference for your own distribution.

## What You Can Compose

- **Tools:** spawn them as plugins, gate them, wrap them, translate them, or
  replace them.
- **Plugins:** run independent binaries over stdio. Rust is common here; the
  boundary is process + lines.
- **Interfaces:** put a TUI, CLI, bridge, or custom surface on the same runtime.
- **Reasoners:** compose LLM calls, scripts, tool calls, agents, orchestrators,
  or any unit that reads context and produces work.
- **Policies:** own approval, routing, persistence, replay, provider choice, and
  dispatch behavior in Lua.
- **Distributions:** ship a complete `init.lua` with plugins and defaults, or
  keep a private config that only fits your machine.

## Install

Use current Just and Bun. `just` lists commands; a namespace such as `just test`
lists its subcommands without running them.

Run the repository example in development mode with `just run-example`.
This builds the engine and plugins from the checkout and uses that checkout's
HEAD for the example agent's commit check.

### Build a release archive

To build a native runtime archive from this checkout, run `just build package`
with a supported host target and a new output directory:

```sh
just build package aarch64-apple-darwin tmp/package
```

The archive's `share/nefor/examples/nefor-agent` contains the installed
example agent, with the exact nefor commit stamped into `config/packages.lua`.
Use it with the archive's engine. `nefor run --prepare-packages` clones the
package loader and nefor package at that same commit and builds missing
executables before the first run. The package builds require Cargo and the
platform build prerequisites, and curl, tar and a SHA-256 utility for the
classifier. See the
[packaging prerequisites and details](docs/source-install.md#pinned-native-runtime-packaging).

This cutover is not published yet. The Git commits must be available to the
public clone before an ordinary installed run works. See the
[installation guide](examples/nefor-agent/docs/installation.md) for source,
artifact, Homebrew and Nix routes.

The example ships with a deterministic offline mock provider, plus
`openai-provider` for OpenAI-compatible APIs and `chatgpt-provider` for the
ChatGPT Responses API.

The example agent's permission modes are documented in
[`examples/nefor-agent/docs/permissions.md`](examples/nefor-agent/docs/permissions.md).

## Quick Start

Run the example:

```sh
nefor
```

The same example agent can run without a terminal, or resume a session in either frontend:

```sh
nefor run --frontend cli --prompt "question"
nefor run --frontend cli --resume SESSION --prompt "follow-up" --format json
nefor run --frontend tui --resume SESSION
```

CLI requires an explicit prompt and prints the final whole-request answer, not
intermediate acknowledgments. The session ID goes to stderr. See the
[CLI reference](docs/reference/cli.md) for output, permission and exit contracts.

A file-only session export (`<session-id>.jsonl`) carries the recorded history,
including any recorded MAG write calls and file references. It is not a backup
of authored workflows. The lead and delegated agents write separate files under
`<sessions-root>/<session-id>/mag/` (`lead/` and `runs/`, respectively).
Back up those workspace files separately if you want to keep the source.
Reopening against the same sessions root leaves those files as they are,
including any edits made outside Nefor. If you reopen from the session file
alone and the workspace source is missing, `mag-preview` and `mag-apply` by
path report `source unavailable`; they do not recreate or run the workflow
from history.

The example defaults to the deterministic `mock-plugin` / `mock-model`, so no
credentials are needed. Edit the copied config to use a real provider, different
tools, or different wiring:

```sh
$EDITOR ~/.config/nefor/config/local.lua
$EDITOR ~/.config/nefor/init.lua
```

A Nefor composition is an `init.lua`. Use the example as the concrete reference
for provider setup, tool gating, session replay, workflow actors, and TUI
wiring.

## Architecture

The engine spawns processes and routes lines through Lua. Everything else is
composition.

| Layer                                                          | What it owns                                                                                                                                                                                 |
| -------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Engine / bus**                                               | Executes plugin commands registered by Lua, routes lines, hosts Lua, stamps identity/time, and reports typed process termination. It owns no sessions, plugin discovery, or shutdown policy. |
| **Plugins** (`plugins/`)                                       | Self-contained work over stdio. Each plugin owns one scoped task.                                                                                                                            |
| **Lua config / example** (`init.lua`, `examples/nefor-agent/`) | Dispatch hooks, actor spawning, policies, persistence, provider/tool wiring, and interfaces.                                                                                                 |
| **Interfaces**                                                 | User surfaces composed over the same bus. The example uses `nefor-tui`; you can wire another.                                                                                                |

Bash-tool test: a plugin should feel like a self-contained utility you could run
from a shell, then compose elsewhere. Plugins should not know their neighbors;
composition belongs in Lua.

## Development

All commands live in the [`justfile`](justfile). Run `just` to see the full list.
Use `just test default` for the bounded deterministic checks and `just test integration` for the
release-bundle and deterministic TUI daily-path suites.

## Docs

- [Nefor Manifesto](docs/manifesto.md)
- [Architecture and writing principles](docs/principles.md)
- [Plugin authoring guide](docs/plugin-authoring.md)
- [Documentation index](docs/index.md)
- [Glossary](docs/glossary.md)
- [Current protocol](docs/protocol.md)
- [Plugins](plugins/README.md)
- [Example agent composition](examples/nefor-agent/README.md)
- [Lua core](lua/core/README.md)

## License

Do whatever you want, i.e. [MIT](./LICENSE).
