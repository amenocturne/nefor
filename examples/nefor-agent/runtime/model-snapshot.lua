-- What an agent's model runs with: the person's current selection of
-- provider, model and effort, plus the compaction policy init.lua chooses.
-- Each run captures its own copy when it starts, so a later /model change
-- reaches the lead but not a workflow agent already running.
return function(compaction_policy)
  return function(current)
    if type(current) ~= "table"
        or type(current.provider) ~= "string" or current.provider == ""
        or type(current.model) ~= "string" or current.model == "" then
      return nil, "current model snapshot requires non-empty provider and model"
    end
    local function resolved()
      local result = { provider = current.provider, model = current.model, compaction_policy = {} }
      for key, value in pairs(compaction_policy) do result.compaction_policy[key] = value end
      if current.reasoning_effort ~= nil then result.reasoning_effort = current.reasoning_effort end
      return result
    end
    local result = resolved()
    result.profiles = { current = resolved() }
    return result
  end
end
