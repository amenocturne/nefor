# Providers and tools

The default provider is `mock-plugin`. To start on ChatGPT, set `provider = "chatgpt"` in `config/local.lua` and optionally set `model`. Alternatively enable a provider with `chatgpt = true`, `openrouter = true`, or `ollama = true` and select its model with `/model`. The corresponding `NEFOR_ENABLE_CHATGPT`, `NEFOR_ENABLE_OPENROUTER`, and `NEFOR_ENABLE_OLLAMA` flags also opt in.

Use `/login chatgpt` in chat for ChatGPT sign-in. OpenRouter uses `OPENAI_PROVIDER_API_KEY`; Ollama uses the local server. `/effort` changes reasoning effort for providers that support it; `/think` is an alias. `/usage` displays provider usage when available.

The lead reads files and images, discovers instructions and skills, and coordinates work through MAG. Workers have the same MAG tools and may be given file writes via the general toolset. Shell commands are workflow nodes, not chat tools.

The example agent selects its lead, read-only and general toolsets from
\x60mag/lib/nefor/toolsets.json\x60. Each declares its own policy (\x60ReadOnly\x60 or
\x60Default\x60); the lead uses \x60Default\x60 so it can start writing agents, although
its own tool list does not include \x60write_file\x60. Each Lua tool defines its
minimum \x60permission\x60 and its \x60approval[policy].decide\x60. Before starting any
actors the example agent checks each selected member against the actual tool sources,
including configured provider sources. Workflow-only operations are not toolset
members. CLI startup still waits for live gate registration; a declaration is
not evidence that a tool is ready.
