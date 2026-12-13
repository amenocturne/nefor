-- Provider choices for this example. Loading the catalog does not read the
-- environment or load translators; init.lua selects entries before calling
-- their option recipes and assembling any actors.

-- OpenAI-compatible providers share one policy for transit failures.
local transport_retry = {
  max_attempts = 8,
  max_rounds = 6,
  backoff_multiplier = 2,
  initial_delay_ms = 500,
  max_delay_ms = 30000,
  round_cooldown_ms = 60000,
  jitter_bps = 1000,
  response_headers_timeout_ms = 120000,
}

-- Mock speaks OpenAI's wire protocol; ChatGPT declares provider tools to the gate.
local wires = {
  mock = { kind = "mock", binary = "mock-plugin", translator = "openai-provider" },
  chatgpt = { kind = "chatgpt", binary = "chatgpt-provider", translator = "chatgpt-provider", sends_tools = true },
  openai = { kind = "openai", binary = "openai-provider", translator = "openai-provider" },
}

return {
  wires = wires,
  -- This order is both binary discovery order and provider actor order.
  stock = {
    {
      name = "mock-plugin",
      kind = "mock",
      -- No enable flag: mock is always present. Relative scripts resolve
      -- against this example (runtime/provider-command.lua).
      options = function(getenv)
        return { mock_script = getenv("NEFOR_MOCK_PROVIDER_SCRIPT") or "mock-provider/init.lua" }
      end,
    },
    {
      name = "chatgpt",
      kind = "chatgpt",
      enable_env = "NEFOR_ENABLE_CHATGPT",
      options = function(_, usage_ids)
        -- ChatGPT uses its binary's default endpoint.
        return { usage = require("runtime.provider-usage").chatgpt(usage_ids) }
      end,
    },
    {
      name = "openrouter",
      kind = "openai",
      enable_env = "NEFOR_ENABLE_OPENROUTER",
      options = function(_, usage_ids)
        local accounting = require("runtime.provider-usage").openrouter(usage_ids)
        return {
          -- Set OPENAI_PROVIDER_API_KEY to the OpenRouter key for this instance.
          base_url = "https://openrouter.ai/api",
          transport_retry = transport_retry,
          request_additions = accounting.request_additions,
          usage = accounting.usage,
        }
      end,
    },
    {
      name = "ollama",
      kind = "openai",
      enable_env = "NEFOR_ENABLE_OLLAMA",
      options = function()
        return {
          static_token = "ollama-local",
          base_url = "http://localhost:11434",
          transport_retry = transport_retry,
        }
      end,
    },
  },
}
