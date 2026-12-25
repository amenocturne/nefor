# Configuration

[`config/settings.lua`](../config/settings.lua) holds what most people change: the model,
skill folders, where files may be written, and all limits. It explains each setting and names the
files for everything else.

What is right for one machine only goes into `config/local.lua`, which Git ignores. It
returns a table with the same names, and `model` is short for the model of the provider it
chooses:

```lua
return {
  provider = "chatgpt",
  model = "gpt-5.6-sol",
  skills_folders = { "/Users/me/skills", ".nefor/skills" },
}
```

Of the `limits`, name only those you change: `limits = { result_bytes = 64 * 1024 }`.

The strongest wins: the command line (`--model`, `--effort`), then `config/local.lua`, then
the environment (`NEFOR_DEFAULT_PROVIDER`, `NEFOR_DEFAULT_MODEL`, `NEFOR_SESSIONS_DIR`),
then `config/settings.lua`. A setting that is misspelt or can't be right stops the start,
and the message says which one and where it is.

## Models

[`config/providers.lua`](../config/providers.lua) lists the providers: `mock-plugin`,
`chatgpt`, `openrouter` and `ollama`.

- **To start with one**, set `provider` and its model as above.
- **To have one more to switch to**, put `chatgpt = true` (or `openrouter`, `ollama`) into
  `config/local.lua`. `/model` then offers its models. The environment variables
  `NEFOR_ENABLE_CHATGPT`, `NEFOR_ENABLE_OPENROUTER` and `NEFOR_ENABLE_OLLAMA` set to 1 do the same.
- **To add another service** that speaks OpenAI's chat completions, describe it in
  `config/local.lua`:

  ```lua
  return {
    extra_providers = {
      { name = "lab", kind = "openai", base_url = "http://localhost:8080" },
    },
  }
  ```

ChatGPT needs a subscription, and `/login chatgpt` in the chat. The others read their key from
`OPENAI_PROVIDER_API_KEY`, or from `static_token` of their entry; Ollama has one already.
Only ChatGPT can shorten a long conversation, so with another provider
`compaction_policy` has to stay `Disabled`.

## Prompts and skills

The texts in `prompt-sources/` are what the agents read: `lead.md` and `worker.md` for the two
roles, `shared.md` for both. [`mag/lib/agents.mag`](../mag/lib/agents.mag) says which role an
agent of a workflow has and which model it uses.
[`runtime/prompts.lua`](../runtime/prompts.lua) puts them together.

A skill is a folder with a `SKILL.md`. In `skills_folders`, an absolute path is for skills
of your own, and a relative one for those a project brings. Agents know the skills of the
folder nefor was started in. When one first does something in another project, it is told
which skills that project has.

## Tools

[`tools.lua`](../tools.lua) is the place for tools of your own and shows how to write one.
Two files say who may use what:

- `mag/lib/nefor/toolsets.json` lists the tools of the lead and of the agents in its
  workflows, and whether an agent may only read (`ReadOnly`) or more (`Default`). It also names
  the tool that starts workflows; an agent that has it waits for the workflows it starts.
- [`config/mag-authoring.lua`](../config/mag-authoring.lua) lists what agents are told about
  writing workflows: guides, MAG modules and toolsets. A module that isn't there can be
  imported but isn't mentioned.

A tool that a toolset names and nobody provides stops the start.

A workflow can also depend on your settings: `actors.lua` passes a few of them on
(`program_inputs`), and a MAG module reads one with `host_input("name", type_tag<Int>())`.
`agents.mag` does that. When one of these changes, workflows are compiled again.

There is no shell tool. Agents run commands as steps of a workflow, where a whole workflow
is approved at once.

## The code

`init.lua` starts everything in order, `actors.lua` lists the parts, `nodes/init.lua`
explains what a workflow's steps do, and `frontend/chat/init.lua` is the map of the chat.
[Architecture](../../../docs/architecture.md) follows a prompt through all of them.
