-- Additional result observations are status-only unless the body entered
-- model context or is unconsumed input in a run that session resume continues.
-- Current resume does not restore live MAG runs. The conversation owns the
-- bounded model settlement; even a prepared feedback batch is not that fact.
-- This record is neither the routed value nor the immutable output artifact.
local tool_protocol = require("nefor.tool_protocol")
local M = {}

function M.batch(field, results)
  local slots = nefor.json.mark_array({})
  for i, result in ipairs(results) do
    slots[i] = {
      id = result.id,
      name = result.name,
      status = tool_protocol.has_error(result) and "error" or "ok",
      output_path = result.output_path,
    }
  end
  return { kind = "tool_result_status", value = { [field] = slots } }
end

return M
