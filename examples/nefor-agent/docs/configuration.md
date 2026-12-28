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

To give the lead a word counter, follow the example in [`tools.lua`](../tools.lua).
Add `local tool = require("libs.tool")` beside the other import and put the
`tool.define { ... },` block inside the `tools` list. Then add `"count_words"` to
the `tools` of `lead` in [`mag/lib/nefor/toolsets.json`](../mag/lib/nefor/toolsets.json).
If a tool named there is missing, the agent won't start.

The mock runs the example’s script by default. To try your own script, set
`NEFOR_MOCK_PROVIDER_SCRIPT` to its absolute path. It gets the provider name and
returns options for the [mock plugin](../../../plugins/mock/lua/mock/init.lua).

The mock only calls tools its script asks for. To try yours, add this just after
`local low = string.lower(user)` in [`mock-provider/init.lua`](../mock-provider/init.lua):

```lua
local text = user:match("^count words (.+)")
if text then return mock.tool_call("count_words", { text = text }) end
```

Restart with the mock and type `count words one two three`. The mock passes the
tool's answer back to you, so you should see `3`.

The same JSON file defines two toolsets for workflows, `read_only` and `general`.
Each lists tools and an approval policy (`ReadOnly` or `Default`). A workflow can
also choose its own. In [the review loop](../mag/lib/review/steps.mag), the
implementer can read and write project files and the reviewer can only read them.
Changing `general` leaves both lists alone.

`starts_workflows` names the tool that starts workflows. An agent that has it waits
for the workflows it starts. [`config/mag-authoring.lua`](../config/mag-authoring.lua)
chooses the library tour, module descriptions and toolsets for workflow authors.
The running MAG plugin supplies the language guide and core modules. The agent
can inspect a module by its import name with `mag-inspect`, even if you leave
it out of the tour.

A workflow can also depend on your settings: `actors.lua` passes a few of them on
(`program_inputs`), and a MAG module reads one with `host_input("name", type_tag<Int>())`.
`agents.mag` does that. When one of these changes, workflows are compiled again.

There is no shell tool. Agents run commands as steps of a workflow, where a whole workflow
is approved at once.

## The code

`init.lua` starts everything in order, `actors.lua` lists the parts, `nodes/init.lua`
explains what a workflow's steps do, and `frontend/chat/init.lua` is the map of the chat.
[Architecture](../../../docs/architecture.md) follows a prompt through all of them.
