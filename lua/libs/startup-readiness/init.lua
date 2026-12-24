-- Waits until all that the first request needs is there: the programs have said hello, and
-- the gate offers the tools.
--
-- There is no deadline. A program may take long to start, and whoever sees one exit says so
-- with `forget`.

local event = require("core.event")
local replay = require("libs.sessions.replay")
local tool_protocol = require("nefor.tool_protocol")

local M = {}

local function missing(required, there)
  local names = {}
  for _, name in ipairs(required) do
    if not there[name] then names[#names + 1] = name end
  end
  table.sort(names)
  return names
end

-- `opts`:
--
--   required_plugins    the names of programs that have to be there
--   required_provider() the provider whose models are in use, or nil. That can change.
--   required_tools, tool_sources, tool_gate
--                       tools that the gate of this name has to offer, and which source
--                       brings which, { [source] = { tool, ... } }. Can be left out.
--   is_ready()          whether the config itself is ready, if it has something to add
--   on_ready()          called once, when all is there
--   notice_after_ms, on_waiting(names)
--                       after this time, who is missing, and again whenever that changes,
--                       the last time with nobody
--
-- Returns `forget(name)`, for a program that has ended: nobody waits for it any more.
function M.wait(opts)
  local here, tools = {}, {} -- the programs and tools that are there, by name
  local done, notice_due, noticed = false, false, ""

  local function missing_programs()
    local required = { table.unpack(opts.required_plugins) }
    required[#required + 1] = opts.required_provider()
    return missing(required, here)
  end

  local function missing_sources()
    local without = {}
    for source, names in pairs(opts.tool_sources or {}) do
      if #missing(names, tools) > 0 then without[#without + 1] = source end
    end
    table.sort(without)
    return without
  end

  local function changed()
    if done then return end
    -- Without the gate no source could bring its tools, so programs come first.
    local names = missing_programs()
    local programs_ready = #names == 0
    if programs_ready then names = missing_sources() end
    local list = table.concat(names, ", ")
    if notice_due and list ~= noticed then
      noticed = list
      opts.on_waiting(names)
    end
    if not programs_ready or #missing(opts.required_tools or {}, tools) > 0 then return end
    if opts.is_ready and not opts.is_ready() then return end
    done = true
    if opts.on_ready then opts.on_ready() end
  end

  nefor.bus.on_event("*", function(entry)
    if done or not replay.broadcast_step(entry) then return end
    local message = event.decode(entry)
    if not message then return end
    local program = message.kind:match("^(.+)%.hello$")
    if program then
      here[program] = true
    elseif message.kind == tool_protocol.registered.kind and message.decoded.from == opts.tool_gate then
      tools = {}
      for _, tool in ipairs(message.body.tools) do tools[tool.name] = true end
    end
    changed()
  end)

  nefor.process.after(opts.notice_after_ms, function()
    notice_due = true
    changed()
  end)

  return { forget = function(name)
    here[name] = true
    changed()
  end }
end

return M
