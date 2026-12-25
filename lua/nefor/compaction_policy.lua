-- When a conversation has to become shorter, and when its model hears that it is getting
-- full. In the example agent nodes/compact.lua does both.
--
-- A config says { kind = "Disabled" }, or in percent of what the model can read:
--
--   soft_percent   here the model gets a notice, and from then on can ask for a compaction
--   step_percent   it gets another one each time so much more is in use
--   hard_percent   here the conversation is compacted before the next request

local M = {}

local function has_only(value, ...)
  local known = {}
  for _, name in ipairs { ... } do known[name] = true end
  for name in pairs(value) do
    if not known[name] then return false end
  end
  return true
end

local function finite(n)
  return type(n) == "number" and n == n and n > -math.huge and n < math.huge
end

function M.is_valid(policy)
  if type(policy) ~= "table" then return false end
  if policy.kind == "Disabled" then return has_only(policy, "kind") end
  local soft, step, hard = policy.soft_percent, policy.step_percent, policy.hard_percent
  return has_only(policy, "soft_percent", "step_percent", "hard_percent")
    and finite(soft) and finite(step) and finite(hard)
    and 0 < soft and soft < hard and hard <= 100 and step > 0
end

-- The last percentage at which the model is told, for one between soft and hard. With a tiny
-- step, counting the steps would overflow; the remainder doesn't.
function M.milestone(policy, percent)
  return percent - math.fmod(percent - policy.soft_percent, policy.step_percent)
end

return M
