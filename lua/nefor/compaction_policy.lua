-- When a conversation has to become shorter, and when its model hears that it is getting
-- full. In the example agent nodes/compact.lua does both.
--
-- A config says { kind = "Disabled" }, or in percent of what the model can read:
--
--   soft_percent   here the model gets a notice, and from then on can ask for a compaction
--   step_percent   it gets another one each time so much more is in use
--   hard_percent   here the conversation is compacted before the next request

local json_data = require("nefor.json_copy")

local M = {}

local THRESHOLDS = { "soft_percent", "step_percent", "hard_percent" }

-- JSON's null is a userdata.
local function absent(value) return value == nil or type(value) == "userdata" end

local function finite(n)
  return type(n) == "number" and n == n and n > -math.huge and n < math.huge
end

local function field_except(value, ...)
  local known = {}
  for _, name in ipairs { ... } do known[name] = true end
  for name in pairs(value) do
    if not known[name] then return tostring(name) end
  end
end

-- === What a config says ===

-- Returns the policy that the functions below take, or nil and what is wrong.
function M.validate(raw)
  if absent(raw) then return nil, "compaction_policy must be explicit; use { kind = \"Disabled\" }" end
  if type(raw) ~= "table" or json_data.is_array(raw) then
    return nil, "compaction_policy must be a closed threshold object or { kind = \"Disabled\" }"
  end
  if raw.kind == "Disabled" then
    local unknown = field_except(raw, "kind")
    if unknown then return nil, "Disabled compaction_policy has unknown field " .. unknown end
    return { kind = "Disabled" }
  end
  local unknown = field_except(raw, table.unpack(THRESHOLDS))
  if unknown then return nil, "compaction_policy has unknown field " .. unknown end
  local soft, step, hard = raw.soft_percent, raw.step_percent, raw.hard_percent
  if not (finite(soft) and finite(step) and finite(hard) and 0 < soft and soft < hard and hard <= 100 and step > 0) then
    return nil, "compaction_policy requires finite 0 < soft_percent < hard_percent <= 100 and step_percent > 0"
  end
  return { kind = "Thresholds", soft_percent = soft, step_percent = step, hard_percent = hard }
end

-- The policy as a config writes it.
function M.raw(policy)
  if policy.kind == "Disabled" then return { kind = "Disabled" } end
  return { soft_percent = policy.soft_percent, step_percent = policy.step_percent,
    hard_percent = policy.hard_percent }
end

-- The last percentage at which the model is told, for one between soft and hard. With a tiny
-- step, counting the steps would overflow; the remainder doesn't.
function M.milestone(policy, percent)
  return percent - math.fmod(percent - policy.soft_percent, policy.step_percent)
end

return M
