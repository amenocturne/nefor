# Plugins

A plugin is a folder with Lua in it, and usually a program that the Lua starts. A config
chooses the ones it wants; [Writing a plugin](../docs/plugin-authoring.md) explains how they work.

| Plugin | What it does | Its Lua |
| --- | --- | --- |
| [`openai`](openai/README.md) | Models of any service with OpenAI's chat completions, such as Ollama or OpenRouter. | in the plugin |
| [`chatgpt`](chatgpt/README.md) | What a ChatGPT subscription offers: models, web search, pictures. | in the plugin |
| [`mag`](mag/README.md) | Compiles MAG programs and runs them as workflows. | `lua/libs/lead-workflow`, `lua/libs/mag-*` |
| [`tool-gate`](tool-gate/README.md) | Decides whether a call of a tool runs, is asked about or is refused. | `lua/libs/compositors/gate.lua` |
| [`basic-tools`](basic-tools/README.md) | Reads and writes files, reads pictures, runs commands. | `lua/libs/basic-tools` |
| [`git-worktree`](git-worktree/README.md) | Creates, opens and finds Git worktrees. | `git_worktree_actor_spec` in `lua/libs/compositors/tools.lua` |
| [`nefor-tui`](nefor-tui/README.md) | Draws the terminal. A Rust library in `nefor`, not a program of its own. | `lua/libs/tui` |
| [`nefor-pm`](nefor-pm/lua/nefor-pm/init.lua) | Downloads and builds other plugins. Lua only; [`examples/doorman/plugins.lua`](../examples/doorman/plugins.lua) shows how to use it. | in the plugin |
