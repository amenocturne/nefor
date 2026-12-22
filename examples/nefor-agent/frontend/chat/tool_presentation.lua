-- What a tool call says in one line or a few: a label, the argument that matters
-- most, and the result. Each tool describes this itself (nefor.tool_display); a
-- tool that doesn't gets its name and all its arguments.

local display = require("nefor.tool_display")

local M = {}

-- Starting a workflow answers in one of two ways: with its result ("sync"), or
-- that it started, the result coming later ("async").
local function delivery_of(entry)
  local starts_workflow = entry.name == "mag-apply" and type(entry.arguments) == "table" and entry.arguments.run_id == nil
  local delayed = entry.display and entry.display.lifecycle == "delayed"
  return starts_workflow and delayed and entry.output ~= nil and entry.completion_delivery or nil
end

function M.projection(entry)
  local projected, err = display.project(entry.display or display.generic(entry.name),
    entry.arguments, entry.output, entry.error)
  if not projected then error("tool display: " .. tostring(err)) end
  local delivery = delivery_of(entry)
  if delivery then projected.label = projected.label .. " [" .. delivery .. "]" end
  return projected
end

function M.title(entry)
  local projection = M.projection(entry)
  local title = projection.label
  if (projection.primary or "") ~= "" then title = title .. " · " .. projection.primary end
  local running = entry.output == nil and not entry.error
  return running and title .. " …" or title
end

return M
