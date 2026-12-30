# Plugins

A plugin is a folder with Lua in it, and usually a program that the Lua starts. A config
chooses the ones it wants; [Writing a plugin](../docs/plugin-authoring.md) explains how they work.

| Plugin | What it does | Its Lua |
| --- | --- | --- |
| [`openai`](openai/README.md) | Models of any service with OpenAI's chat completions, such as Ollama or OpenRouter. | in the plugin |
| [`mock`](mock/lua/mock/init.lua) | A scripted model for demos and tests, with no account or network. | Lua only |
| [`chatgpt`](chatgpt/README.md) | What a ChatGPT subscription offers: models, web search, pictures. | in the plugin |
| [`mag`](mag/README.md) | Compiles MAG programs and runs them as workflows. | in the plugin |
| [`tool-gate`](tool-gate/README.md) | Decides whether a call of a tool runs, is asked about or is refused. | in the plugin |
| [`basic-tools`](basic-tools/README.md) | Reads and writes files, reads pictures, runs commands. | in the plugin |
| [`nefor-pm`](nefor-pm/lua/nefor-pm/init.lua) | Downloads and builds other plugins. Lua only; [`examples/02-doorman/plugins.lua`](../examples/02-doorman/plugins.lua) shows how to use it. | in the plugin |

## Principles

**Make each plugin useful on its own.** A plugin declares its inputs, outputs,
settings, environment and lifecycle. It can be Lua alone or use a separate
program. Neither form should require a particular neighbor, an implicit startup
order (coordinate readiness explicitly) or an application's vocabulary.

Could another application use the plugin without impersonating its neighbors?

**Keep relationships outside the endpoints.** If two plugins speak different
languages, give translation one visible home in the composition. The same goes
for routing and policy. Neither plugin should need editing when the other is
replaced.
