# Providers and tools

The default provider is `mock-plugin`. To start on ChatGPT, set `provider = "chatgpt"` in `config/local.lua` and optionally set `model`. Alternatively enable a provider with `chatgpt = true`, `openrouter = true`, or `ollama = true` and select its model with `/model`. The corresponding `NEFOR_ENABLE_CHATGPT`, `NEFOR_ENABLE_OPENROUTER`, and `NEFOR_ENABLE_OLLAMA` flags also opt in.

Use `/login chatgpt` in chat for ChatGPT sign-in. OpenRouter uses `OPENAI_PROVIDER_API_KEY`; Ollama uses the local server. `/effort` changes reasoning effort for providers that support it; `/think` is an alias. `/usage` displays provider usage when available.

The lead reads files and images, discovers instructions and skills, and coordinates work through MAG. Workers can await runs and may be given file writes via the general toolset. Shell commands are workflow nodes, not chat tools.
