-- One acknowledged session selection, captured independently for each run.
local M = {}

local function copy_resolved(model)
  -- These adapters do not support automatic compaction.
  local result = {
    provider = model.provider, model = model.model,
    compaction_policy = { kind = "Disabled" },
  }
  if model.reasoning_effort ~= nil then
    result.reasoning_effort = model.reasoning_effort
  end
  return result
end

function M.snapshot(current)
  if type(current) ~= "table"
      or type(current.provider) ~= "string" or current.provider == ""
      or type(current.model) ~= "string" or current.model == "" then
    error("current model snapshot requires non-empty provider and model", 0)
  end
  local result = copy_resolved(current)
  result.profiles = { current = copy_resolved(current) }
  return result
end

return M
