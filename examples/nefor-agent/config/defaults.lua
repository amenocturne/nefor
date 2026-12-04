-- Data shared by the engine and chat entry points; requiring this file does
-- not read the environment, load machine-local overrides or start anything.
return {
  provider = "mock-plugin",
  model = "mock-model",
  reasoning_effort = "xhigh",
  provider_models = { chatgpt = "gpt-5.6-sol" },
  usage_ids = { chatgpt = "chatgpt/subscription", openrouter = "openrouter/session-total" },
}
