-- The actors of the model providers in config/providers.lua: which of them start, and what
-- each is made with.
--
-- A provider keeps its own copy of every conversation, so a request names only the
-- conversation. All of them stay up while the person switches between their models.
local provider_actor = require("libs.compositors.provider")
local translated_provider = require("libs.compositors.translated-provider")
local provider_history = require("libs.provider-history")

local M = {}

-- === The programs ===

local function flag(command, name, value)
  if value == nil then return end
  command[#command + 1] = name
  command[#command + 1] = tostring(value)
end

local function append(command, more)
  for _, argument in ipairs(more or {}) do command[#command + 1] = argument end
end

M.command = {}

-- A script written with libs.mock-provider.
function M.command.mock(binary, provider, root, lua_root)
  local script = provider.mock_script
  if script:sub(1, 1) ~= "/" then script = root .. "/" .. script end
  return { binary, "--name", provider.name, "--script", script, "--lua-root", lua_root }
end

-- It lists its models itself, and the person picks one with /model.
function M.command.chatgpt(binary, provider)
  local command = { binary, "--name", provider.name }
  flag(command, "--base-url", provider.base_url)
  flag(command, "--response-headers-timeout-ms", provider.response_headers_timeout_ms)
  flag(command, "--stream-idle-timeout-ms", provider.stream_idle_timeout_ms)
  append(command, provider.extra_args)
  return command
end

-- By `kind`: the program, the translator of a provider that has no plugin yet, what an
-- entry must have, and what else it can have.
local KINDS = {
  mock = { binary = "mock-plugin", translator = "libs.mock-provider.translator", needs = "mock_script" },
  chatgpt = { binary = "chatgpt-provider", translator = "chatgpt-provider", has_tools = true,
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
    subscription = {
      usage_id = usage_id,
      request_kind = "chatgpt.usage.requested",
      updated_kind = "chatgpt.usage.updated",
      error_kind = "chatgpt.usage.error",
      extract = require("chatgpt-provider").usage_reading,
    },
  }
end

-- What the session has cost, from the price of each answer. The second value asks for it.
function M.usage.openai(usage_id)
  return {
    exposures = { { usage_id = usage_id, initial = { kind = "unknown" } } },
    contributions = { {
      usage_id = usage_id,
      extension = "cost",
      byok_extension = "is_byok",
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
  for i, provider in ipairs(chosen) do binaries[i] = KINDS[provider.kind].binary end
  return binaries
end

-- Each reader keeps its own copy. The lead also announces a model restored
-- from a saved session, after applying any command-line choices.
function M.follow_selection(initial)
  local provider = initial
  nefor.bus.on_event(require("nefor.agentic_loop_protocol").model_in_use.kind, function(entry)
    provider = require("core.event").decode(entry).body.provider
  end)
  return function() return provider end
end

-- The services of kind `openai` come from a plugin, plugins/openai. It gives a client that
-- talks to one, and knows nothing of this agent. The actor around the client brings what is
-- the agent's: the conversation, the tools, the cost.
local function openai_actor(provider, program, agent)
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

-- ChatGPT and the mock have only a program, and a translator between the messages every
-- actor knows and those of the program.
local function translated_actor(provider, program, agent, opts)
  local kind = KINDS[provider.kind]
  agent.translator = require(kind.translator).translator
  agent.tool_gate = kind.has_tools and opts.tool_gate or nil
  agent.selected_provider = M.follow_selection(opts.settings.provider)
  local command = M.command[provider.kind](program, provider, opts.root, opts.lua_root)
  local spec, err = translated_provider.spawn_spec(provider.name, command, agent)
  if err then return nil, err end
  return translated_provider.json_lines(spec)
end

-- `opts`: the paths of the programs by name (`binaries`), the config's folder (`root`) and
-- the one of nefor's libraries (`lua_root`), the `settings`, the `tool_gate`,
-- and `project_skills`, which says what skills a folder has
-- (skills.lua).
function M.actors(chosen, opts)
  local actors = {}
  for i, provider in ipairs(chosen) do
    local agent = { conversations = provider_history.new(), project_skill_notice = opts.project_skills }
    local usage_id = M.usage_id(provider)
    if usage_id then agent.usage, agent.request_additions = M.usage[provider.kind](usage_id) end
    local make = provider.kind == "openai" and openai_actor or translated_actor
    local actor, err = make(provider, opts.binaries[KINDS[provider.kind].binary], agent, opts)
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
