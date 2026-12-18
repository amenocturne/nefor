# plugins/

Process-isolated plugins. Each plugin is its own crate with a binary entry point.

## Layout

- `nefor-tui/` — terminal rendering library linked into `nefor`, not a standalone plugin.
- `openai-provider/` — OpenAI-compatible `/v1/chat/completions` HTTP provider.
- `chatgpt-provider/` — ChatGPT-subscription Responses API provider with OAuth login.
- `mag/` — MAG actor kernel: executes compiled `.mag` programs as actor constellations.
- `tool-gate/` — tool advertisement + permission gate.
- `basic-tools/` — file/image/edit/process capabilities behind the Lua-defined `read_file`, `read_image`, `write_file`, `process.exec`, `shell.script` tools.
- `git-worktree/` — explicit Git worktree creation and reuse validation for MAG workflows.
- `mock-plugin/` — Lua-scripted JSON-lines process for integration tests.

## Authoring

A plugin is a plain program; its owning actor in the config connects it to the bus. Inside this repository the convention is one JSON object per line, with `{"ready":true}` as the first line (`lua/libs/json-lines-plugin`). chatgpt-provider and tool-gate still read and write NCP envelopes; see [`../docs/protocol.md`](../docs/protocol.md) for that wire shape and [`../docs/plugin-authoring.md`](../docs/plugin-authoring.md) for guidance.
