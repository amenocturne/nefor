# Providers and tools

The default provider is `mock-plugin`. To start on ChatGPT, set `provider = "chatgpt"` in `config/settings.lua` or `config/local.lua`, and `model` if you want another one than the default. To have a provider without starting on it, put `chatgpt = true`, `openrouter = true`, or `ollama = true` in `config/local.lua` and choose its model with `/model`. The corresponding `NEFOR_ENABLE_CHATGPT`, `NEFOR_ENABLE_OPENROUTER`, and `NEFOR_ENABLE_OLLAMA` flags also opt in.

Use `/login chatgpt` in chat for ChatGPT sign-in. OpenRouter uses `OPENAI_PROVIDER_API_KEY`; Ollama uses the local server. `/effort` changes reasoning effort for providers that support it; `/think` is an alias. `/usage` displays provider usage when available.

The lead reads files and images, discovers instructions and skills, and coordinates work through MAG. Workers have the same MAG tools and may be given file writes via the general toolset. Shell commands are workflow nodes, not chat tools.

`mag/lib/nefor/toolsets.json` says which tools the lead and the agents of its workflows
have. Each toolset has a policy, `ReadOnly` or `Default`. The lead's is `Default`, so it can
start agents that write, although its own list has no `write_file`. Every tool declares the
`permission` it needs and what it thinks of a call under each policy
(`approval[policy].decide`). Before anything starts, the example checks that each tool of a
toolset exists in one of the sources, those of the enabled providers included, and that the
toolset's policy allows it.
