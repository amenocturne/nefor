-- Where the models are.
--
-- An entry without `enable`, like the mock, always starts. Another one starts when
-- config/settings.lua chooses it, when config/local.lua says `<its name> = true`, or when
-- the environment variable in `enable` is 1. The person can switch between those that
-- have started with /model.
--
-- `kind` says how the provider is talked to (runtime/providers.lua): `chatgpt`, `mock`,
-- or `openai` for the many services that speak the protocol of OpenAI's chat
-- completions. To use one more of those, copy the ollama entry, or put a table like it
-- into `extra_providers` of config/local.lua. All of them read their key from the one
-- variable OPENAI_PROVIDER_API_KEY, unless the entry has a `static_token`. So two services
-- with a key of their own need a `static_token` in at least one of them.

-- What happens when a request can't be sent or breaks off. The attempts of a round wait
-- longer and longer; after a round there is a longer break. ChatGPT has rules of its own.
local retry = {
  max_attempts = 8,           -- of a round
  max_rounds = 6,
  initial_delay_ms = 500,     -- before the second attempt …
  backoff_multiplier = 2,     -- … and this many times longer before each further one,
  max_delay_ms = 30000,       -- up to this
  round_cooldown_ms = 60000,  -- the break between two rounds
  jitter_bps = 1000,          -- how much a wait may differ, in hundredths of a percent
  connect_timeout_ms = 10000,           -- until there is a connection
  response_headers_timeout_ms = 120000, -- until the answer begins
  -- The longest silence in an answer. A model that thinks for longer still sends
  -- something to say so.
  stream_idle_timeout_ms = 300000,
  -- The longest time with only such signs of life. OpenRouter sends them also when the
  -- service behind it has stopped answering, and names no limit. This one is ours.
  stream_event_timeout_ms = 900000,
  short_request_timeout_ms = 30000, -- for the list of models, after which /model says why not
}

return {
  retry = retry, -- for every provider of kind "openai" without a `transport_retry` of its own
  { name = "mock-plugin", kind = "mock",
    -- What it answers.
    mock_script = os.getenv("NEFOR_MOCK_PROVIDER_SCRIPT") or "mock-provider/init.lua" },
  { name = "chatgpt", kind = "chatgpt", enable = "NEFOR_ENABLE_CHATGPT",
    response_headers_timeout_ms = retry.response_headers_timeout_ms,
    stream_idle_timeout_ms = retry.stream_idle_timeout_ms,
    connect_timeout_ms = retry.connect_timeout_ms,
    -- For the list of models, what is left of the plan, and one look at the web, after which
    -- the agent reads that it failed.
    short_request_timeout_ms = 120000,
    -- Between two attempts, also when ChatGPT asks for a longer wait.
    max_delay_ms = retry.max_delay_ms },
  { name = "openrouter", kind = "openai", enable = "NEFOR_ENABLE_OPENROUTER",
    base_url = "https://openrouter.ai/api",
    -- It says what each answer costs. The status line and /usage show the sum. (What is
    -- left of a ChatGPT plan is always there.)
    reports_cost = true },
  { name = "ollama", kind = "openai", enable = "NEFOR_ENABLE_OLLAMA",
    base_url = "http://localhost:11434",
    static_token = "ollama-local" }, -- it takes any
}
