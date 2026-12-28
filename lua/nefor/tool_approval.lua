-- Approval vocabulary shared by tools, the workflow runner and the MAG kernel.
--
-- An approval policy says what an agent may do with its tools. Policies form
-- one sequence from the narrowest to the widest; this list is that order for
-- Lua, and it repeats the constructor order of `ToolApprovalPolicy` in
-- `plugins/mag/lib/nefor/contracts.mag` (lua/libs/tool/tests/approval_test.lua checks that
-- the two agree). Compare policies only through this module.
--
-- A tool's decision function answers, for one call under one policy, with one
-- of three results: `safe` (run it), `unsure` (it could not be shown to be
-- safe) or `denied` (it must not run). What the gate does with a result under
-- a policy and a permission mode is the gate's table
-- (plugins/tool-gate/src/policy.rs), not this module's.

local M = {}

M.ReadOnly = "ReadOnly"
M.Default = "Default"

-- Narrowest first.
M.POLICIES = { M.ReadOnly, M.Default }

local RANK = {}
for index, name in ipairs(M.POLICIES) do RANK[name] = index end

function M.is_policy(value) return RANK[value] ~= nil end

-- Whether `left` allows more than `right`. A ceiling refuses what is wider, so a policy that
-- nobody knows counts as wider.
function M.wider(left, right)
  local a, b = RANK[left], RANK[right]
  return a == nil or b == nil or a > b
end

-- The policy name of a lowered MAG `ToolApprovalPolicy` value
-- (`{ constructor = "ReadOnly" }`), or nil and a message.
function M.from_mag(value)
  local name = type(value) == "table" and value.constructor or nil
  if not M.is_policy(name) then
    return nil, "expected a ToolApprovalPolicy (" .. table.concat(M.POLICIES, " | ") .. ")"
  end
  return name
end

M.safe = "safe"
M.unsure = "unsure"
M.denied = "denied"

local SEVERITY = { [M.safe] = 1, [M.unsure] = 2, [M.denied] = 3 }

-- The more severe of two results. One that nobody knows denies.
function M.combine(left, right)
  local a, b = SEVERITY[left], SEVERITY[right]
  if a == nil or b == nil then return M.denied end
  return a >= b and left or right
end

-- nil when `result` (with `reason`) is a valid decision, otherwise what is
-- wrong with it. `unsure` and `denied` must say why.
function M.check_decision(result, reason)
  if result == nil then return "it gives no result" end
  if not SEVERITY[result] then
    return "`" .. tostring(result) .. "` is not one of safe, unsure, denied"
  end
  if result ~= M.safe and (type(reason) ~= "string" or reason == "") then
    return "`" .. result .. "` needs a reason"
  end
  if reason ~= nil and type(reason) ~= "string" then return "the reason must be a string" end
  return nil
end

-- Asks `decide`, which a config calls `rule`, with the arguments after it. One that
-- raises gives nil and a problem that names the rule: the caller still needs an answer.
function M.ask(rule, decide, ...)
  local ran, result, reason = pcall(decide, ...)
  if not ran then return nil, "`" .. rule .. "` failed: " .. tostring(result) end
  return result, reason
end

-- The text a tool that is always denied for a ReadOnly agent adds to its
-- description for such an agent.
function M.read_only_rejection(reason)
  return "Your approval policy is ReadOnly, so every call to this tool is rejected: " .. reason .. "."
end

return M
