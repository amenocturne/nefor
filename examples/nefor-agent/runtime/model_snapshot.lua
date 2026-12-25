-- What the agents of a run answer with: the provider, model and effort the person had
-- chosen when it started. A later /model reaches the lead, and no agent that already works.
--
-- A graph names one of `profiles`. The example's agents all name "current"
-- (mag/lib/agents.mag); another one here would let a workflow choose, say, a cheaper
-- model for small tasks.
return function(chosen)
  local function model()
    return { provider = chosen.provider, model = chosen.model, reasoning_effort = chosen.reasoning_effort }
  end
  local snapshot = model()
  snapshot.profiles = { current = model() }
  return snapshot
end
