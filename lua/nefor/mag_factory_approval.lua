-- Plain-data factory_approvals contract, keyed by qualified factory identity.
-- permission is checked against the creator before obtaining any verdict;
-- judge describes separate review of a capability's arguments. cancel is
-- explicitly a noop here: routing, not approval metadata, owns wire cancel.
local approval = require("nefor.tool_approval")
local dense = require("nefor.json_copy").dense
local M = {}

local function text(value) return type(value) == "string" and value ~= "" end

function M.qualified(identity)
  return text(identity) and identity:find("%.") ~= nil
end

local function exact(value, fields)
  if type(value) ~= "table" then return false end
  for key in pairs(value) do if not fields[key] then return false end end
  for key in pairs(fields) do if value[key] == nil then return false end end
  return true
end

local function noop(value)
  return exact(value, { kind = true }) and value.kind == "noop"
end

function M.problem(contract)
  if not exact(contract, { noun = true, permission = true, judge = true, cancel = true })
      or not text(contract.noun) then
    return "must contain noun, permission, judge and cancel"
  end
  local permission = contract.permission
  if not noop(permission) then
    if type(permission) ~= "table" then return "permission must be an object" end
    if permission.kind == "minimum" then
      if not exact(permission, {kind = true, policy = true, reason = true})
          or not approval.is_policy(permission.policy) or not text(permission.reason) then
        return "minimum permission needs a valid policy and reason"
      end
    elseif permission.kind == "agent" then
      if not exact(permission, {kind = true, parameter = true}) or not text(permission.parameter) then
        return "agent permission needs a policy parameter"
      end
    else
      return "permission must be noop, minimum or agent"
    end
  end
  local judge = contract.judge
  if not noop(judge) then
    if not exact(judge, {kind = true, tool = true, arguments = true, shown = true})
        or judge.kind ~= "capability" or not text(judge.tool) or not text(judge.shown)
        or not dense(judge.arguments) or #judge.arguments == 0 then
      return "judge must be noop or a capability with tool, arguments and shown"
    end
    local seen = {}
    for _, name in ipairs(judge.arguments) do
      if not text(name) or seen[name] then
        return "judge.arguments must list distinct parameters"
      end
      seen[name] = true
    end
  end
  if not noop(contract.cancel) then return "cancel must be an explicit noop; routing owns wire cancel" end
  return nil
end

return M
