-- Change only the staged flow example at its explicit fixture hook. Real actor
-- registration, provider replies, and frontend reduction still run normally.
local function actor_step(steps, name)
  for i, step in ipairs(steps) do
    if step.actors and #step.actors == 1 and step.actors[1].name == name then
      return i, step
    end
  end
  error("flow fixture cannot find actor step: " .. name, 0)
end

local function gate_first(steps)
  local function take(name)
    local index, step = actor_step(steps, name)
    assert(step.before == nil, "flow fixture cannot move a step with an install hook")
    table.remove(steps, index)
    return step
  end
  local lead = take("lead-workflow")
  local reads = take("read-only-tools")
  local basic = take("basic-tools")
  local worktrees = take("git-worktree")
  local gate_index, gate = actor_step(steps, "tool-gate")
  table.insert(steps, gate_index, { before = function()
    local started = false
    nefor.bus.on_event(gate.actors[1].name .. ".hello", function()
      if started then return end
      started = true
      local actor = require("core.actor")
      actor.spawn(lead.actors[1])
      actor.spawn(reads.actors[1])
    end)
  end })
  table.insert(steps, gate_index + 2, basic)
  table.insert(steps, gate_index + 3, worktrees)
end

return function(phase, value)
  local id = os.getenv("NEFOR_FLOW_ID")
  local dir = assert(os.getenv("NEFOR_FLOW_DIR"))
  if phase == "package-checkouts" then
    -- Install da from the flow's local directory, not its pinned release.
    value.da = assert(os.getenv("NEFOR_FLOW_LOCAL_DA"))
  elseif phase == "actor-start" then
    if id == "F-busy-and-cancel/in-flight-tool" then
      local _, basic = actor_step(value, "basic-tools")
      dofile(dir .. "/cancel-hook.lua")(basic.actors[1])
    end
    if os.getenv("NEFOR_FLOW_GATE_FIRST") == "1" then gate_first(value) end
  elseif phase == "chat-update" and id == "F-sessions/absent-effort" then
    return dofile(dir .. "/observe.lua")(value)
  end
  return value
end
