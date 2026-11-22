# Configuration

## Starter settings

Keep machine-local preferences in `config/local.lua`, which is ignored by Git. The file must return a table; if it fails to load, startup stops.

```lua
return {
  provider = "mock-plugin",
  model = "mock-model",
  reasoning_effort = "medium",
  skills_folders = { ".claude/skills", ".codex/skills", ".nefor/skills" },
}
```

`init.lua` selects skill folders. Use absolute paths for shared folders, or relative paths for the starting directory or a project supplied to `skill`. Each skill lives at `<folder>/<name>/SKILL.md` (lowercase `skill.md` also works).

Edit the lead, worker, and shared text in `prompt-sources/`. `config/prompts.lua` assembles those fragments; `init.lua` adds the MAG authoring material.

## Providers

See [Providers and tools](providers-and-tools.md) for opt-ins. The lead and newly started workers use the current session model and reasoning effort.
