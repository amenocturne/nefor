-- What the agents of a run answer with: the provider, model and effort the person had
-- chosen when it started, and the compaction policy of config/settings.lua. A later
-- /model reaches the lead, and no agent that already works.
--
-- A graph names one of `profiles`. The example's agents all name "current"
-- (mag/lib/agents.mag); another one here would let a workflow choose, say, a cheaper
-- model for small tasks.
return function(compaction_policy)
  return function(chosen)
    local function model()
      local policy = {}
      for name, value in pairs(compaction_policy) do policy[name] = value end
      return { provider = chosen.provider, model = chosen.model, reasoning_effort = chosen.reasoning_effort,
        compaction_policy = policy }
    end
    local snapshot = model()
    snapshot.profiles = { current = model() }
    return snapshot
  end
end
