-- The actors of the model providers in config/providers.lua: which of them start, and what
-- each is made with.
--
-- A provider keeps its own copy of every conversation, so a request names only the
-- conversation. All of them stay up while the person switches between their models.
local provider_actor = require("libs.compositors.provider")
local provider_history = require("libs.provider-history")

local M = {}

-- By `kind`: the program, if there is one, what an entry must have, and what else it can
-- have.
local KINDS = {
  mock = { needs = "mock_script" },
  chatgpt = { binary = "chatgpt-provider",
    fields = { "base_url", "response_headers_timeout_ms", "stream_idle_timeout_ms", "extra_args" } },
  openai = { binary = "openai-provider", needs = "base_url",
    fields = { "static_token", "reports_cost", "transport_retry", "model", "extra_args" } },
}

-- === What an account has used ===

-- How an account is called: `<provider>/<what is counted>`. Nothing for a provider that
-- says nothing about it.
function M.usage_id(provider)
  if provider.kind == "chatgpt" then return provider.name .. "/subscription" end
  if provider.reports_cost then return provider.name .. "/session-total" end
end

M.usage = {}

-- How much of the plan is left, as ChatGPT reports it.
function M.usage.chatgpt(usage_id)
  return {
    exposures = { { usage_id = usage_id, initial = { kind = "unknown" } } },
    subscription = { usage_id = usage_id },
  }
end

-- What is known of some prices together, or nothing. The service can leave out any of them.
local function sum(...)
  local prices, total = table.pack(...), nil
  for i = 1, prices.n do
    local price = prices[i]
    if type(price) == "number" and price >= 0 then total = (total or 0) + price end
  end
  return total
end

-- What an answer has cost, as OpenRouter reports it. If it used a key that the person has
-- with the upstream provider, that one sends a bill too.
local function openrouter_price(usage)
  local reported = usage.extensions or {}
  local details = reported.cost_details
  if reported.is_byok ~= true or type(details) ~= "table" then return sum(reported.cost) end
  local upstream = sum(details.upstream_inference_cost)
    or sum(details.upstream_inference_prompt_cost, details.upstream_inference_completions_cost)
  return sum(reported.cost, upstream)
end

-- What the session has cost, from the price of each answer. The second value asks for it.
function M.usage.openai(usage_id)
  return {
    exposures = { { usage_id = usage_id, initial = { kind = "unknown" } } },
    contributions = { {
      usage_id = usage_id,
      price = openrouter_price,
      currency = "USD",
      event_kind = "openrouter.usage.cost_contribution.recorded", -- saved sessions have it
    } },
  }, { usage = { include = true } }
end

-- === Which ones start ===

local function invalid(where, message)
  return nil, { code = "invalid_setting", message = where .. ": " .. message }
end

-- What is wrong with an entry, or nothing. `names` are those of the entries before it.
local function problem_with(provider, names)
  if type(provider) ~= "table" or type(provider.name) ~= "string" or provider.name == "" then
    return "every provider needs a name"
  end
  local name, kind = provider.name, KINDS[provider.kind]
  if names[name] then return ("two providers are called %q"):format(name) end
  if not kind then
    return ("%q has the kind %q; there are mock, chatgpt and openai"):format(name, tostring(provider.kind))
  end
  if kind.needs and type(provider[kind.needs]) ~= "string" then return ("%q needs a `%s`"):format(name, kind.needs) end
  local known = { name = true, kind = true, enable = true }
  if kind.needs then known[kind.needs] = true end
  for _, field in ipairs(kind.fields or {}) do known[field] = true end
  for field in pairs(provider) do
    if not known[field] then return ("%q has a `%s`, which a provider of kind %q doesn't use"):format(name, field, provider.kind) end
  end
end

local YES = { ["1"] = true, ["true"] = true, ["TRUE"] = true, yes = true, YES = true }

-- The providers that start: those of `catalog` (config/providers.lua) that the settings
-- or the environment ask for, and `extra_providers`.
function M.choose(catalog, settings)
  local chosen, started, names = {}, {}, {}
  local function start(provider)
    if provider.kind == "openai" and not provider.transport_retry then
      local own = provider
      provider = { transport_retry = catalog.retry }
      for name, value in pairs(own) do provider[name] = value end
    end
    chosen[#chosen + 1], started[provider.name] = provider, true
  end

  for _, provider in ipairs(catalog) do
    local problem = problem_with(provider, names)
    if problem then return invalid("config/providers.lua", problem) end
    names[provider.name] = true
    if not provider.enable or provider.name == settings.provider or settings[provider.name]
        or YES[os.getenv(provider.enable)] then start(provider) end
  end
  for _, provider in ipairs(settings.extra_providers or {}) do
    local problem = problem_with(provider, names)
    if problem then return invalid("config/local.lua", "`extra_providers`: " .. problem) end
    names[provider.name] = true
    start(provider)
  end

  if not started[settings.provider] then
    local known = {}
    for name in pairs(names) do known[#known + 1] = name end
    table.sort(known)
    return invalid(settings.provider_from, ("there is no provider %q; there are %s"):format(settings.provider,
      table.concat(known, ", ")))
  end
  if not settings.model then
    return invalid("config/settings.lua", ("`models` has no model for the provider %q"):format(settings.provider))
  end
  return chosen
end

-- The accounts the chat can show, also of providers that haven't started: /usage says so.
function M.usage_ids(catalog, settings)
  local ids = {}
  for _, provider in ipairs(catalog) do ids[#ids + 1] = M.usage_id(provider) end
  for _, provider in ipairs(settings.extra_providers or {}) do ids[#ids + 1] = M.usage_id(provider) end
  return ids
end

-- The programs of the chosen providers.
function M.binaries(chosen)
  local binaries = {}
  for _, provider in ipairs(chosen) do binaries[#binaries + 1] = KINDS[provider.kind].binary end
  return binaries
end

-- The provider whose model is in use, also after a saved session has restored one.
function M.follow_selection(initial)
  local provider = initial
  nefor.bus.on_event(require("nefor.agentic_loop_protocol").model_in_use.kind, function(entry)
    provider = require("core.event").decode(entry).body.provider
  end)
  return function() return provider end
end

-- === By kind, the actor of an entry ===
--
-- A plugin gives a client that talks to a service, and knows nothing of this agent. The
-- actor around the client brings what is the agent's: the conversation, the tools, the cost.
-- `agent` are its options, and `program` the path of the plugin's program.

local make = {}

-- plugins/openai, for every service that speaks its protocol.
function make.openai(provider, program, agent)
  local key = provider.static_token or os.getenv("OPENAI_PROVIDER_API_KEY")
  if key == "" then key = nil end
  agent.model, agent.has_key = provider.model, key ~= nil
  return provider_actor.new(provider.name, function(hooks)
    return require("openai").start {
      name = provider.name, base_url = provider.base_url, key = key, model = provider.model,
      retry = provider.transport_retry, program = program, arguments = provider.extra_args,
      on_ready = hooks.on_ready, on_stderr = hooks.on_stderr, on_exit = hooks.on_exit,
    }
  end, agent)
end

-- plugins/chatgpt. It lists its models itself, and the person picks one with /model. Its
-- agents can also look at the web.
function make.chatgpt(provider, program, agent, opts)
  local client
  local actor = provider_actor.new(provider.name, function(hooks)
    client = require("chatgpt").start {
      name = provider.name, base_url = provider.base_url, program = program, arguments = provider.extra_args,
      response_headers_timeout_ms = provider.response_headers_timeout_ms,
      stream_idle_timeout_ms = provider.stream_idle_timeout_ms,
      on_account = hooks.on_account, on_limits = hooks.on_limits,
      on_ready = hooks.on_ready, on_stderr = hooks.on_stderr, on_exit = hooks.on_exit,
    }
    return client
  end, agent)
  actor.tools = require("libs.tool").actor {
    gate = opts.tool_gate, source = require("libs.web-tools").source(provider.name, client),
  }
  return actor
end

-- libs.mock-provider, which answers what a script says and has no program. The script gets
-- the name of the provider and returns the options of the mock.
function make.mock(provider, _, agent, opts)
  local path = provider.mock_script
  if path:sub(1, 1) ~= "/" then path = opts.root .. "/" .. path end
  local script, problem = loadfile(path)
  if not script then return invalid(provider.name, "`mock_script`: " .. problem) end
  local returned = script(provider.name)
  if type(returned) ~= "table" then return invalid(provider.name, "`mock_script` must return a table: " .. path) end
  local options = {}
  for name, value in pairs(returned) do options[name] = value end
  options.name, options.model = provider.name, options.model or "mock-model"
  agent.model, agent.has_key = options.model, true
  return provider_actor.new(provider.name, function(hooks)
    options.on_ready, options.on_exit = hooks.on_ready, hooks.on_exit
    return require("libs.mock-provider").start(options)
  end, agent)
end

-- `opts`: the paths of the programs by name (`binaries`), the config's folder (`root`), the
-- `settings`, the `tool_gate`, and `project_skills`, which says what skills a folder has
-- (skills.lua).
function M.actors(chosen, opts)
  local actors = {}
  for i, provider in ipairs(chosen) do
    local agent = { conversations = provider_history.new(), project_skill_notice = opts.project_skills }
    local usage_id = M.usage_id(provider)
    if usage_id then agent.usage, agent.request_additions = M.usage[provider.kind](usage_id) end
    local actor, err = make[provider.kind](provider, opts.binaries[KINDS[provider.kind].binary], agent, opts)
    if err then return nil, err end
    -- Every request of such an agent would fail.
    if provider.name == opts.settings.provider and opts.settings.compaction_policy.kind ~= "Disabled"
        and actor.compaction_capability.kind ~= "supported" then
      return invalid("config/settings.lua", ("`compaction_policy` needs a provider that can shorten a conversation, and %q can't; "
        .. 'only ChatGPT can. Use { kind = "Disabled" }'):format(provider.name))
    end
    actors[i] = actor
  end
  return actors
end

return M
