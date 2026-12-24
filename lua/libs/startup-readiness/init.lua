-- Startup barrier for prompt-bearing surfaces.
--
-- A final plugin hello only proves spawn ordering. Readiness instead requires
-- explicit liveness from every actor the first turn needs and the complete
-- public tool catalog assembled by tool-gate.
--
-- There is no deadline: a program may take long to start, and one that exits
-- is reported by its `on_exit`. After `notice_after_ms`, `on_waiting(names)`
-- hears who is still missing, and hears again whenever that changes, the last
-- time with an empty list.

local tool_protocol = require("nefor.tool_protocol")
local chat_protocol = require("nefor.chat_protocol")
local M = {}

local function set(values)
  local out = {}
  for _, value in ipairs(values or {}) do out[value] = true end
  return out
end

local function new_barrier(opts)
  opts = opts or {}
  local required_tools = set(opts.required_tools)
  local required_actions = set(opts.required_actions)
  local tool_sources = opts.tool_sources or {}
  local live_plugins = {}
  local advertised_tools, advertised_actions = {}, {}
  local settled = false
  local notice_due, noticed = false, ""

  local function missing(required, observed)
    local out = {}
    for name in pairs(required) do
      if not observed[name] then out[#out + 1] = name end
    end
    table.sort(out)
    return out
  end

  local function missing_sources(missing_tools)
    local missing_set = set(missing_tools)
    local sources = {}
    for source, tools in pairs(tool_sources) do
      local lacks = false
      for _, name in ipairs(tools) do lacks = lacks or missing_set[name] end
      if lacks then sources[#sources + 1] = source end
    end
    table.sort(sources)
    return sources
  end

  local function required_plugin_set()
    local values = opts.required_plugins
    if type(values) == "function" then values = values() end
    local required = set(values)
    if type(opts.required_provider) == "function" then
      local provider = opts.required_provider()
      if type(provider) == "string" and provider ~= "" then required[provider] = true end
    end
    return required
  end

  local function snapshot()
    local plugins = missing(required_plugin_set(), live_plugins)
    local tools = missing(required_tools, advertised_tools)
    for _, action in ipairs(missing(required_actions, advertised_actions)) do tools[#tools + 1] = action end
    table.sort(tools)
    return {
      ready = #plugins == 0 and #tools == 0 and (opts.is_ready == nil or opts.is_ready()),
      missing_plugins = plugins,
      missing_tools = tools,
      missing_sources = missing_sources(tools),
    }
  end

  local function changed()
    if settled then return end
    local state = snapshot()
    -- Without the gate no source could bring its tools, so programs come first.
    local names = #state.missing_plugins > 0 and state.missing_plugins or state.missing_sources
    local list = table.concat(names, ", ")
    if notice_due and list ~= noticed then
      noticed = list
      opts.on_waiting(names)
    end
    if not state.ready then return end
    settled = true
    if opts.on_ready then opts.on_ready() end
  end

  local function observe(body, replayed)
    if settled or replayed or type(body) ~= "table" then return end
    local kind = body.kind
    if type(kind) ~= "string" then return end

    local plugin = kind:match("^(.+)%.hello$")
    if plugin then live_plugins[plugin] = true end
    if kind == chat_protocol.surface_ready.kind then live_plugins["chat-surface"] = true end

    if kind == tool_protocol.registered.kind then
      local replacement = {}
      for _, schema in ipairs(body.tools or {}) do
        if type(schema) == "table" and type(schema.name) == "string" then
          replacement[schema.name] = true
        end
      end
      advertised_tools = replacement
      advertised_actions = set(body.workflow_actions)
    end
    changed()
  end

  local function give_notice()
    notice_due = true
    changed()
  end

  -- Whoever saw this program exit says so. Nobody waits for it any more.
  local function forget(plugin)
    live_plugins[plugin] = true
    changed()
  end

  return {
    observe = observe,
    give_notice = give_notice,
    forget = forget,
    snapshot = snapshot,
    settled = function() return settled end,
  }
end

function M.wait(opts)
  local json_decode = require("core.json_decode")
  opts = opts or {}
  local barrier = new_barrier(opts)
  local replay = require("libs.sessions.replay")

  nefor.bus.on_event("*", function(entry)
    if barrier.settled() then return end
    local payload = type(entry) == "table" and entry.payload or nil
    if type(payload) ~= "string" then return end
    local env = json_decode.owned(payload)
    if type(env) ~= "table" or type(env.body) ~= "table" then return end
    if opts.tool_gate ~= nil and env.body.kind == tool_protocol.registered.kind
        and (env.from ~= opts.tool_gate or env.type ~= "event" or not replay.original_broadcast_step(entry)) then
      return
    end
    barrier.observe(env.body)
  end)

  if opts.on_waiting then nefor.process.after(opts.notice_after_ms, barrier.give_notice) end
  return barrier
end

M._new = new_barrier

return M
