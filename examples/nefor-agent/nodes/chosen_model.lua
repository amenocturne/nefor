-- Which model an agent asks: { provider, model, reasoning_effort, provider_options }.
local M = {}

-- What the graph says of it. It names one of the config's profiles
-- (runtime/model_snapshot.lua), or writes the model down. Returns nil and why, when there is
-- none.
function M.first(node)
  local model = node.config.model
  if model.constructor == "Profile" then
    local found = node.context.model_snapshot.profiles[model.value]
    return found, not found and ("there is no model profile %q"):format(model.value) or nil
  end
  local effort = model.value.reasoning_effort
  return { provider = model.value.provider, model = model.value.model,
    reasoning_effort = effort.constructor == "Some" and effort.value or nil }
end

-- The one that comes next, when a person chooses another.
function M.next(options)
  local effort = options.reasoning_effort
  return { provider = options.provider, model = options.model,
    reasoning_effort = effort.present and effort.value or nil, provider_options = options.provider_options }
end

return M
