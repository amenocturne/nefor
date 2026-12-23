-- Where the models are.
--
-- The mock always starts. Another provider starts when config/settings.lua chooses it,
-- when config/local.lua says `<its name> = true`, or when its variable (`enable`) is set
-- to 1. Whichever have started can be chosen in the chat with /model.
--
-- Most services speak the protocol of OpenAI's chat completions. To use one more, copy
-- the ollama entry, or put a table like it into `extra_providers` of config/local.lua.
-- The key for such a service is read from OPENAI_PROVIDER_API_KEY.

-- When a request can't be sent or breaks off: up to 8 attempts, each after twice the
-- wait of the one before, then a minute's break; 6 times that. ChatGPT has its own.
local retry = {
  max_attempts = 8,
  max_rounds = 6,
  initial_delay_ms = 500,
  backoff_multiplier = 2,
  max_delay_ms = 30000,
  round_cooldown_ms = 60000,
  jitter_bps = 1000, -- waits differ by up to 10%, so that clients don't return together
  response_headers_timeout_ms = 120000,
  -- The longest silence in an answer. A model that thinks for longer still sends
  -- something to say so.
  stream_idle_timeout_ms = 300000,
  -- The longest time with only such signs of life. OpenRouter sends them also when the
  -- service behind it has stopped answering, and names no limit. This one is ours.
  stream_event_timeout_ms = 900000,
}

-- `kind` says which program talks to the provider (runtime/providers.lua). What an
-- account has used is shown in the status line under its `usage_id`.
return {
  retry = retry, -- for every provider of kind "openai" without a `transport_retry` of its own
  { name = "mock-plugin", kind = "mock",
    -- What it answers.
    mock_script = os.getenv("NEFOR_MOCK_PROVIDER_SCRIPT") or "mock-provider/init.lua" },
  { name = "chatgpt", kind = "chatgpt", enable = "NEFOR_ENABLE_CHATGPT",
    usage_id = "chatgpt/subscription",
    response_headers_timeout_ms = retry.response_headers_timeout_ms,
    stream_idle_timeout_ms = retry.stream_idle_timeout_ms },
  { name = "openrouter", kind = "openai", enable = "NEFOR_ENABLE_OPENROUTER",
    base_url = "https://openrouter.ai/api",
    usage_id = "openrouter/session-total" },
  { name = "ollama", kind = "openai", enable = "NEFOR_ENABLE_OLLAMA",
    base_url = "http://localhost:11434",
    static_token = "ollama-local" }, -- it takes any
}
