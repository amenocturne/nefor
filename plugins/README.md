# plugins/

Process-isolated NCP plugins. Each plugin is its own crate with a binary entry point.

## Layout

- `nefor-tui/` — terminal rendering library linked into `nefor`, not a standalone plugin.
- `openai-provider/` — OpenAI-compatible `/v1/chat/completions` HTTP provider.
- `chatgpt-provider/` — ChatGPT-subscription Responses API provider with OAuth login.
- `mag/` — MAG actor kernel: executes compiled `.mag` programs as actor constellations.
- `tool-gate/` — tool advertisement + permission gate.
- `basic-tools/` — file/image/edit/process capabilities behind the Lua-defined `read_file`, `read_image`, `write_file`, `process.exec`, `shell.script` tools.
- `git-worktree/` — explicit Git worktree creation and reuse validation for MAG workflows.
- `mock-plugin/` — scriptable NCP actor for integration tests.

## Authoring

A plugin reads NCP envelopes from stdin and writes them to stdout, line-delimited. See [`../docs/protocol.md`](../docs/protocol.md) for the wire shape and [`../docs/plugin-authoring.md`](../docs/plugin-authoring.md) for guidance.
