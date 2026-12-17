local M = {}
local queued_input = require("frontend.chat.queued_input")

M.ESCAPE_DELAY_MS = 600

local function copy_table(source)
  local out = {}
  for key, value in pairs(source or {}) do out[key] = value end
  return out
end

local function clear_escape(state)
  local next_state = copy_table(state)
  next_state.last_esc_ms = nil
  next_state.escape_token = nil
  next_state.escape_count = nil
  return next_state
end

local function arm_escape(state, now_ms, count)
  local next_state = copy_table(state)
  local token = (state.escape_token_seq or 0) + 1
  next_state.last_esc_ms = now_ms
  next_state.escape_token = token
  next_state.escape_token_seq = token
  next_state.escape_count = count
  return next_state, {
    { kind = "schedule_escape_timeout", token = token, delay_ms = M.ESCAPE_DELAY_MS },
  }
end

function M.hard_stop_lead(state, turn_id)
  local next_state, restored_queue = queued_input.restore(state)
  next_state = clear_escape(next_state)
  return next_state, { { kind = "hard_stop_lead", turn_id = turn_id } }, { restored_queue = restored_queue }
end

function M.terminate_all(state)
  local next_state, restored_queue = queued_input.restore(state)
  next_state = clear_escape(next_state)
  return next_state, {
    { kind = "hard_stop_lead" },
    { kind = "terminate_all_workflows" },
  }, { restored_queue = restored_queue }
end

function M.escape(state, now_ms)
  if state.escape_token ~= nil and state.last_esc_ms ~= nil
      and now_ms - state.last_esc_ms <= M.ESCAPE_DELAY_MS then
    if state.escape_count == 2 then return M.terminate_all(state) end
    if state.escape_count == 1 then
      local next_state, decisions, metadata = M.hard_stop_lead(state)
      local armed, timeout_decisions = arm_escape(next_state, now_ms, 2)
      decisions[#decisions + 1] = timeout_decisions[1]
      return armed, decisions, metadata
    end
  end

  local next_state, decisions = arm_escape(state, now_ms, 1)
  return next_state, decisions, { restored_queue = false }
end

function M.arm_rewind(state, now_ms)
  return arm_escape(state, now_ms, 2)
end

function M.escape_timeout(state, token)
  if token ~= state.escape_token then
    return state, {}, { restored_queue = false }
  end

  local next_state = clear_escape(state)
  if state.escape_count == 1 and state.queued_entry_id ~= nil then
    return next_state, { { kind = "steer_queued" } }, { restored_queue = false }
  end
  return next_state, {}, { restored_queue = false }
end

local function active(run)
  return type(run) == "table" and run.completed_at_ms == nil
end

function M.confirm_termination(state, request)
  if type(request) ~= "table" then return copy_table(state), {}, { restored_queue = false } end

  if request.scope == "one" then
    local run = (state.runs or {})[request.run_id]
    if not active(run) then return copy_table(state), {}, { restored_queue = false } end
    if run.principal == "lead" then
      if request.turn_id == nil or request.turn_id ~= state.active_turn_id then
        return copy_table(state), {}, { restored_queue = false }
      end
      return M.hard_stop_lead(state, request.turn_id)
    end
    return copy_table(state), {
      { kind = "terminate_workflow", run_id = request.run_id },
    }, { restored_queue = false }
  end

  if request.scope ~= "all" then return copy_table(state), {}, { restored_queue = false } end

  return M.terminate_all(state)
end

return M
