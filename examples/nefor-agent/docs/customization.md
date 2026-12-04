# Configuration

## Example agent settings

Keep machine-local preferences in `config/local.lua`, which is ignored by Git. The file must return a table; if it fails to load, startup stops.

```lua
return {
  provider = "mock-plugin",
  model = "mock-model",
  reasoning_effort = "medium",
  skills_folders = { ".claude/skills", ".codex/skills", ".nefor/skills" },
}
```

`init.lua` selects skill folders. Use absolute paths for shared folders and relative paths for the starting directory and for projects. An agent's first dispatched tool action in a project announces the skills from its relative folders in that agent's conversation history and later model requests. The example agent uses the tool's existing filesystem scope (including the Git root when applicable); there is no project selector. Starting in a subdirectory does not make the launch project a new scope. The announcement is once per project in the agent’s active history. To load a project skill, pass the announced path to `skill`. Each skill lives at `<folder>/<name>/SKILL.md` (lowercase `skill.md` also works).

Edit the lead, worker, and shared text in `prompt-sources/`. `config/prompts.lua` assembles those fragments; `init.lua` adds the MAG authoring material.

## Providers

See [Providers and tools](providers-and-tools.md) for opt-ins. The lead and newly started workers use the current session model and reasoning effort.

The example selects its command classifier policy in `init.lua`. To replace the
stock `config/classifier.lua` flag table, set `classifier_args` in
`config/local.lua` with complete `ReadOnly` and `Default` flag arrays. This
changes which commands the gate considers approved; the mode rules still apply.

To append providers without changing `init.lua`, set `extra_providers` in
`config/local.lua` to an array of provider specifications. Give each a unique
`name`; use the examples in `init.lua` as templates for the `kind` and options.
