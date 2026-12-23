-- The actors of the model providers in config/providers.lua: which of them start, which
-- program each one runs, and with what arguments.
--
-- A provider keeps its own copy of every conversation, so a request names only the
-- conversation. All of them stay up while the person switches between their models.
local compositor = require("libs.compositors.provider")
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
  return { binary, "--script", script, "--lua-root", lua_root }
end

function M.command.openai(binary, provider)
  local command = { binary, "--name", provider.name, "--base-url", provider.base_url }
  flag(command, "--model", provider.model)
  append(command, provider.extra_args)
  append(command, require("openai-provider").retry_args(provider.transport_retry))
  return command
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

-- By `kind`. The translator turns the messages every actor knows into those of the
-- program and back.
local KINDS = {
  mock = { binary = "mock-plugin", translator = "libs.mock-provider.translator" },
  chatgpt = { binary = "chatgpt-provider", translator = "chatgpt-provider", has_tools = true },
  openai = { binary = "openai-provider", translator = "openai-provider" },
}

-- === What an account has used ===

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

-- What the session has cost. OpenRouter says the price of an answer when it is asked to.
function M.usage.openai(usage_id)
  return {
    exposures = { { usage_id = usage_id, initial = { kind = "unknown" } } },
    contributions = { {
      usage_id = usage_id,
      extension = "cost",
      byok_extension = "is_byok",
      currency = "USD",
      event_kind = "openrouter.usage.cost_contribution.recorded",
    } },
  }, { usage = { include = true } }
end

-- === Which ones start ===

local YES = { ["1"] = true, ["true"] = true, ["TRUE"] = true, yes = true, YES = true }

-- The providers of `catalog` that start with these settings, and those the settings add.
-- `asked` is one that was named on the command line, if any.
function M.choose(catalog, settings, asked)
  local chosen, names = {}, {}
  local function add(provider)
    if provider.kind == "openai" and not provider.transport_retry then
      local own = provider
      provider = { transport_retry = catalog.retry }
      for name, value in pairs(own) do provider[name] = value end
    end
    chosen[#chosen + 1], names[provider.name] = provider, true
  end
  for _, provider in ipairs(catalog) do
    if not provider.enable or provider.name == settings.provider or settings[provider.name]
        or YES[os.getenv(provider.enable)] then add(provider) end
  end
  for _, provider in ipairs(settings.extra_providers or {}) do
    if not KINDS[provider.kind] then
      return nil, { code = "unknown_provider_kind",
        message = ("extra_providers: %s has the unknown kind %q"):format(provider.name, provider.kind) }
    end
    add(provider)
  end
  if asked and not names[asked] then return nil, { code = "unknown_provider", message = asked } end
  return chosen
end

-- The programs of the chosen providers.
function M.binaries(chosen)
  local binaries = {}
  for i, provider in ipairs(chosen) do binaries[i] = KINDS[provider.kind].binary end
  return binaries
end

-- `opts`: the paths of the programs by name (`binaries`), the config's folder (`root`) and
-- the one of nefor's libraries (`lua_root`), the `tool_gate`, `selected_provider()`, and
-- `project_skills`, which says what skills a folder has (skills.lua).
function M.actors(chosen, opts)
  local actors = {}
  for i, provider in ipairs(chosen) do
    local kind = KINDS[provider.kind]
    local command = M.command[provider.kind](opts.binaries[kind.binary], provider, opts.root, opts.lua_root)
    local usage, additions
    if provider.usage_id then usage, additions = M.usage[provider.kind](provider.usage_id) end
    local actor, err = compositor.spawn_spec(provider.name, command, {
      translator = require(kind.translator).translator,
      tool_gate = kind.has_tools and opts.tool_gate or nil,
      static_token = provider.static_token,
      selected_provider = opts.selected_provider,
      conversations = provider_history.new(),
      project_skill_notice = opts.project_skills,
      request_additions = additions,
      usage = usage,
    })
    if err then return nil, err end
    actors[i] = compositor.json_lines(actor)
  end
  return actors
end

return M
