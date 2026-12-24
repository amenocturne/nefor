-- Whether a workflow keeps to the permission of the agent that starts it. Nobody
-- can allow one that doesn't, whatever the permission mode. One that does still has
-- to be judged: its commands, for example, may be more than that agent may run.

local approval = require("nefor.tool_approval")
local contract = require("nefor.mag_factory_approval")

local function contains(list, value)
  for _, item in ipairs(list) do if item == value then return true end end
  return false
end

-- Why `node` may not be in a workflow of an agent with `policy`, or nil.
-- `approvals` is what MAG says of each kind of node.
local function node_problem(node, policy, approvals)
  if not contract.qualified(node.factory) then return "the artifact does not name a qualified factory" end
  local declared = approvals[node.factory]
  if declared == nil then return "the runtime did not advertise this factory's approval contract" end
  local problem = contract.problem(declared)
  if problem then return problem end

  local permission = declared.permission
  if permission.kind == "minimum" and approval.wider(permission.policy, policy) then
    return permission.reason .. " (requires " .. permission.policy .. ")"
  elseif permission.kind == "agent" then
    local name = permission.parameter
    -- Its value in the program is then only a placeholder.
    if contains(node.bound, name) then
      return "the agent's permission parameter `" .. name .. "` is bound at run time"
    end
    local wanted
    wanted, problem = approval.from_mag(node.params[name])
    if not wanted then return "invalid `" .. name .. "`: " .. problem end
    if approval.wider(wanted, policy) then
      return "the agent's approval policy is wider than its creator's (requires " .. wanted .. ")"
    end
  end
end

-- What is wrong with each node of `program` (program.lua) that needs more than
-- `policy`, or can't be checked; nil when the workflow keeps to it.
return function(program, policy, approvals)
  if not approval.is_policy(policy) then return "missing or unknown creator approval policy" end
  local problems = {}
  for _, node in ipairs(program.nodes) do
    local problem = node_problem(node, policy, approvals)
    if problem then problems[#problems + 1] = "- node `" .. node.name .. "`: " .. problem end
  end
  if #problems == 0 then return nil end
  return "the workflow does not satisfy its creator's approval ceiling:\n" .. table.concat(problems, "\n")
end
