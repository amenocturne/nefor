-- What a tool call says in one line or a few: a label, the argument that matters most, and the
-- result. Each tool describes this itself (nefor.tool_display); a tool that doesn't gets its
-- name and all its arguments. A saved session is on screen before the tools are known, so the
-- description is looked up each time.
local display = require("nefor.tool_display")

local M = {}

function M.projection(state, entry)
  local described = state.tool_displays[entry.name]
  local projected = display.project(described or display.generic(entry.name),
    entry.arguments, entry.output, entry.error)
  -- Starting a workflow answers in one of two ways: with its result, or that it started, and
  -- then the result comes later.
  if described and described.lifecycle == "delayed" and entry.output ~= nil and not entry.error then
    projected.label = projected.label .. (entry.started_workflow and " [async]" or " [sync]")
  end
  return projected
end

function M.title(entry, projection)
  local title = projection.label
  if (projection.primary or "") ~= "" then title = title .. " · " .. projection.primary end
  return entry.output == nil and title .. " …" or title
end

return M
