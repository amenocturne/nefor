-- Plain-data factory_approvals contract, keyed by qualified factory identity.
-- permission is checked against the creator before obtaining any verdict;
-- judge describes separate review of a capability's arguments. cancel is
-- explicitly a noop here: routing, not approval metadata, owns wire cancel.
local approval = require("nefor.tool_approval")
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

function M.dense(value)
  if type(value) ~= "table" then return false end
  local count = 0
  for key in pairs(value) do
    if type(key) ~= "number" or key < 1 or key % 1 ~= 0 then return false end
    count = count + 1
  end
  for index = 1, count do if value[index] == nil then return false end end
  return true
end

local function noop(value)
  return exact(value, { kind = true }) and value.kind == "noop"
end

local function decision(value)
  return M.dense(value) and (#value == 1 or #value == 2)
    and approval.check_decision(value[1], value[2]) == nil
end

-- At registration, params proves that all referenced names are declared.
-- Wire consumers can also validate the contract without a factory schema.
function M.problem(contract, params)
  if not exact(contract, { noun = true, permission = true, judge = true, cancel = true })
      or not text(contract.noun) then
    return "must contain noun, permission, judge and cancel"
  end
  local function declared(name)
    return text(name) and (params == nil or params[name] ~= nil)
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
      if not exact(permission, {kind = true, parameter = true}) or not declared(permission.parameter) then
        return "agent permission needs a declared policy parameter"
      end
    else
      return "permission must be noop, minimum or agent"
    end
  end
  local judge = contract.judge
  if not noop(judge) then
    if not exact(judge, {kind = true, tool = true, arguments = true, shown = true, runtime_bound = true})
        or judge.kind ~= "capability" or not text(judge.tool) or not declared(judge.shown)
        or not M.dense(judge.arguments) or #judge.arguments == 0
        or type(judge.runtime_bound) ~= "table" then
      return "judge must be noop or a capability with tool, arguments, shown and runtime_bound"
    end
    local seen = {}
    for _, name in ipairs(judge.arguments) do
      if not declared(name) or seen[name] or judge.runtime_bound[name] == nil then
        return "judge.arguments must list distinct declared parameters with runtime_bound meanings"
      end
      seen[name] = true
    end
    for name, meaning in pairs(judge.runtime_bound) do
      if not declared(name) or (meaning ~= "ignored" and not decision(meaning)) then
        return "judge.runtime_bound must map declared parameters to ignored or a valid decision"
      end
    end
    for name in pairs(params or {}) do
      if judge.runtime_bound[name] == nil then
        return "judge.runtime_bound does not define param " .. tostring(name)
      end
    end
  end
  if not noop(contract.cancel) then return "cancel must be an explicit noop; routing owns wire cancel" end
  return nil
end

return M
