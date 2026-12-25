-- What the agents of a run answer with: the provider, model and effort the person had
-- chosen when it started. A later /model reaches the lead, and no agent that already works.
--
-- A graph names one of these profiles. The example's agents all name "current"
-- (mag/lib/agents.mag); another one here would let a workflow choose, say, a cheaper
-- model for small tasks.
return function(chosen)
  return { profiles = {
    current = { provider = chosen.provider, model = chosen.model, reasoning_effort = chosen.reasoning_effort },
  } }
end
