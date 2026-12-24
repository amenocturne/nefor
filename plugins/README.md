# plugins/

Process-isolated plugins. Each plugin is its own crate with a binary entry point.

## Layout

- `nefor-tui/` — terminal rendering library linked into `nefor`, not a standalone plugin.
- `openai/` — models of any service with OpenAI's `/v1/chat/completions`: a Lua library, and the program it starts.
- `chatgpt/` — what a ChatGPT subscription offers, such as models, web search and images: a Lua library, and the program it starts.
- `mag/` — MAG actor kernel: executes compiled `.mag` programs as actor constellations.
- `tool-gate/` — tool advertisement + permission gate.
- `basic-tools/` — file/image/edit/process capabilities behind the Lua-defined `read_file`, `read_image`, `write_file`, `process.exec`, `shell.script` tools.
- `git-worktree/` — explicit Git worktree creation and reuse validation for MAG workflows.
- `mock-plugin/` — Lua-scripted JSON-lines process for integration tests.

## Authoring

A plugin is a plain program; its owning actor in the config connects it to the bus. Inside this repository the convention is one JSON object per line, with `{"ready":true}` as the first line (`lua/libs/json-lines-plugin`). Every plugin here follows it.
