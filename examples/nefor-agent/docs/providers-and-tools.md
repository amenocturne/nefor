# Providers and tools

The default provider is `mock-plugin`. To start on ChatGPT, set `provider = "chatgpt"` in `config/settings.lua` or `config/local.lua`, and its model in `models` there, or as `model` in `config/local.lua`. If the two files don't name a model for the provider, the start stops and says so. To have a provider without starting on it, put `chatgpt = true`, `openrouter = true`, or `ollama = true` in `config/local.lua` and choose its model with `/model`. The corresponding `NEFOR_ENABLE_CHATGPT`, `NEFOR_ENABLE_OPENROUTER`, and `NEFOR_ENABLE_OLLAMA` flags also opt in.

Use `/login chatgpt` in chat for ChatGPT sign-in. OpenRouter uses `OPENAI_PROVIDER_API_KEY`, and so does every other provider of kind `openai` without a `static_token`; Ollama uses the local server and needs no key. `/effort` changes reasoning effort for providers that support it; `/think` is an alias. `/usage` shows what is left of a ChatGPT plan, and what the session has cost at a provider with `reports_cost` in `config/providers.lua` (OpenRouter).

Only ChatGPT can shorten a conversation. With any other provider, leave `compaction_policy` in `config/settings.lua` at `Disabled`; otherwise the start stops and says so.

The lead reads files and images, discovers instructions and skills, and coordinates work through MAG. Workers have the same MAG tools and may be given file writes via the general toolset. Shell commands are workflow nodes, not chat tools.

`mag/lib/nefor/toolsets.json` says which tools the lead and the agents of its workflows
have. Each toolset has a policy, `ReadOnly` or `Default`. The lead's is `Default`, so it can
start agents that write, although its own list has no `write_file`. Every tool declares the
`permission` it needs and what it thinks of a call under each policy
(`approval[policy].decide`). Before anything starts, the example checks that each tool of a
toolset, and the one in `starts_workflows`, exists in one of the sources, those of the enabled
providers included, and that the toolset's policy allows it.

`starts_workflows` in the same file is the name of the tool that starts a workflow, here
`mag-apply`. A workflow agent whose toolset has it gets the results of the workflows it
starts and waits for them; no agent has a setting for that. In a config where agents start
no workflows it is `null`.
