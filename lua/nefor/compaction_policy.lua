-- When a conversation has to become shorter, and when its model hears that it is getting
-- full. This only decides; nodes/turn/compaction.lua of the example agent acts on it.
--
-- A config says { kind = "Disabled" }, or in percent of what the model can read:
--
--   soft_percent   here the model gets a notice, and from then on can ask for a compaction
--   step_percent   it gets another one each time so much more is in use
--   hard_percent   here the conversation is compacted before the next request

local context_usage = require("nefor.context_usage")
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

-- The same as `validate`, also for a `CompactionPolicy` of a MAG program.
function M.lower(value)
  if type(value) ~= "table" or value.constructor == nil then return M.validate(value) end
  local unknown = field_except(value, "constructor", "value")
  if unknown then return nil, "invalid CompactionPolicy field " .. unknown end
  if value.constructor == "Disabled" and absent(value.value) then return M.validate { kind = "Disabled" } end
  if value.constructor == "Thresholds" and not absent(value.value) then return M.validate(value.value) end
  return nil, "invalid CompactionPolicy variant"
end

-- === What to do ===
--
-- `state` is what `reduce` made of the conversation's facts.

-- What comes before the next request: { kind = "Allow" } for nothing, "Compact", or "Notice"
-- with its `notice_data`. `measured` is how much the last response says is in use, if known.
function M.preflight(policy, state, measured, regular_window)
  if policy.kind == "Disabled" then return { kind = "Allow" } end
  if not finite(regular_window) or regular_window <= 0 then
    return nil, "compaction_policy requires a positive regular_window"
  end
  local total = context_usage.total(measured)
  if not total then return { kind = "Allow" } end
  local percent = 100 * (total / regular_window)
  if percent >= policy.hard_percent then return { kind = "Compact", trigger = "hard" } end
  if percent < policy.soft_percent or state.outstanding_notice then return { kind = "Allow" } end
  -- With a tiny step, counting the steps would overflow; the remainder doesn't.
  local milestone = percent - math.fmod(percent - policy.soft_percent, policy.step_percent)
  if milestone >= policy.hard_percent or milestone <= (state.notified_through or 0) then return { kind = "Allow" } end
  return { kind = "Notice", notice_data = { milestone_percent = milestone, measured_percent = percent,
    total_tokens = total, regular_window = regular_window } }
end

local function is_about(notice, scope)
  return notice.provider == scope.provider and notice.model == scope.model and notice.history_id == scope.history_id
end

-- Whether the model may compact its conversation itself: once it has read a notice about
-- this model and history, `capability`. Returns nil and why not.
function M.self_eligibility(policy, state, capability)
  if capability.kind ~= "supported" then return nil, "compaction_unsupported" end
  local notice = (state.notices or {})[state.delivered_notice_id]
  if policy.kind == "Disabled" or not notice or notice.epoch_id ~= state.epoch_id or not is_about(notice, capability) then
    return nil, "compaction_notification_required"
  end
  return { kind = "Allowed" }
end

-- === What the facts of a conversation come to ===

local function contains(list, value)
  for _, item in ipairs(list) do
    if item == value then return true end
  end
  return false
end

-- The state after one more fact. A new conversation and each compaction start over.
--
--   epoch_id              since when it counts
--   notices               by id, each with the `request_ids` of the requests that had it
--   outstanding_notice    one that the model hasn't read yet
--   notified_through      the percentage of the last one that was in a request
--   delivered_notice_id   the last one that the model has read
function M.reduce(state, fact)
  if fact.kind == "conversation_created" then return { epoch_id = fact.event_id, notices = {} } end
  if fact.kind == "context_compaction_completed" then return { epoch_id = fact.request_id, notices = {} } end
  state = json_data.copy(state)
  if fact.epoch_id ~= state.epoch_id then return state end
  state.notices = state.notices or {}

  if fact.kind == "context_notice_appended" then
    local notice = { notice_id = fact.notice_id, epoch_id = fact.epoch_id,
      milestone_percent = fact.milestone_percent, message_id = fact.message_id,
      provider = fact.provider, model = fact.model, history_id = fact.history_id, request_ids = {} }
    state.notices[fact.notice_id], state.outstanding_notice = notice, notice
    return state
  end

  local notice = state.notices[fact.notice_id]
  if not notice or not is_about(notice, fact) then return state end
  local included = contains(notice.request_ids, fact.request_id)
  if fact.kind == "context_notice_included" then
    if not included then table.insert(notice.request_ids, fact.request_id) end
    state.notified_through = math.max(state.notified_through or 0, notice.milestone_percent)
  elseif fact.kind == "context_notice_delivered" and included then
    state.delivered_notice_id = fact.notice_id
    local waiting = state.outstanding_notice
    if waiting and waiting.notice_id == fact.notice_id then state.outstanding_notice = nil end
  end
  return state
end

return M
