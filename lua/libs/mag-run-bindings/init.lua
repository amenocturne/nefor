-- Which run MAG started in which scope, and who runs there: the lead or a subagent. What a
-- message says about the run it comes from counts only if MAG said the same.
local M = {}

function M.new()
  local runs = {} -- by scope
  local bindings = {}

  -- For every `mag.run_started`, with its sender.
  function bindings.bind(started, from)
    if from ~= "mag" then return end
    if started.principal ~= "lead" and started.principal ~= "subagent" then return end
    runs[started.scope] = started
  end

  -- Whether `invocation`, which says who called a tool, agrees with it.
  function bindings.validate(invocation)
    local run = runs[invocation.run_scope]
    return run ~= nil and run.session_id == invocation.session_id
      and run.run_id == invocation.run_id and run.principal == invocation.principal
      and invocation.capability_id:find(run.scope .. "/", 1, true) == 1
  end

  return bindings
end

return M
