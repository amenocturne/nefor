# Configuration

## Settings

[`config/settings.lua`](../config/settings.lua) holds the model, the reasoning effort, skill
folders, write folders, approvals and timeouts, and names the files for everything else.

Settings for one machine go in `config/local.lua`, which Git ignores. It returns a table
with the same names, and what it says wins:

```lua
return {
  provider = "chatgpt",
  model = "gpt-5.6-sol",
  reasoning_effort = "medium",
  skills_folders = { "/Users/me/skills", ".nefor/skills" },
}
```

`NEFOR_DEFAULT_PROVIDER`, `NEFOR_DEFAULT_MODEL`, `NEFOR_SESSIONS_DIR` and
`NEFOR_STARTUP_TIMEOUT_MS` replace a setting too, unless `config/local.lua` has it. The
options `--model` and `--effort` win over all of them. If `config/local.lua` can't be
loaded, startup stops and says why.

## Prompts

Edit the texts in `prompt-sources/`: `lead.md` and `worker.md` are the roles, and
`shared.md` is for both. `reasoners.md` introduces the part about MAG, whose content is
listed in `config/mag-authoring.lua`. `runtime/prompts.lua` puts a prompt together.

## Skills

A skill is a folder with a `SKILL.md` (or `skill.md`). Use an absolute path in
`skills_folders` for skills of your own, and a relative one for those a project brings.
Agents know the skills of the folder nefor was started in from their prompt. Relative
folders are also looked up in every other project: when an agent first does something
there, it is told once which skills that project has. To load one of them, it passes the
project's path to `skill`. Starting in a subfolder of a repository doesn't make it a
project of its own.

## Providers

See [Providers and tools](providers-and-tools.md). The lead and the workers it starts use the
session's current model and reasoning effort.

To add a provider without editing `config/providers.lua`, put it in `extra_providers` of
`config/local.lua`. It is a table like the ones in that file, with a `name` of its own:

```lua
return {
  extra_providers = {
    { name = "lab", kind = "openai", base_url = "http://localhost:8080" },
  },
}
```
