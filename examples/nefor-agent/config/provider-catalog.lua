-- Loading the catalog does not read the environment or load translators.
-- At startup, init.lua supplies the opt-in rule for the stock live providers.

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
-- `speaks` names how the process talks to its actor: one JSON object per line,
-- or NCP envelopes.
local wires = {
  mock = { kind = "mock", binary = "mock-plugin", translator = "openai-provider", speaks = "json-lines" },
  chatgpt = { kind = "chatgpt", binary = "chatgpt-provider", translator = "chatgpt-provider", sends_tools = true,
    speaks = "ncp" },
  openai = { kind = "openai", binary = "openai-provider", translator = "openai-provider", speaks = "json-lines" },
}

-- This order is both binary discovery order and provider actor order.
local stock = {
  {
    name = "mock-plugin",
    kind = "mock",
    always = true,
    -- Relative scripts resolve against this example (runtime/provider-command.lua).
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
}

local function resolve(selection)
  local providers = {}
  for _, choice in ipairs(stock) do
    if choice.always or selection.opted_in(choice.name, choice.enable_env) then
      local options = choice.options(selection.getenv, selection.usage_ids)
      options.name = choice.name
      providers[#providers + 1] = { wire = wires[choice.kind], options = options }
    end
  end

  -- Extra providers keep their authored options and are appended in list order.
  for _, options in ipairs(selection.extra_providers or {}) do
    local wire = wires[options.kind]
    if not wire then
      return nil, {
        code = "unknown_provider_kind",
        message = "examples/nefor-agent/init.lua: unknown provider kind: " .. tostring(options.kind),
      }
    end
    providers[#providers + 1] = { wire = wire, options = options }
  end
  return providers
end

return { resolve = resolve }
