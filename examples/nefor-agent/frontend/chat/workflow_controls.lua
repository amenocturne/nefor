-- Stopping things: what repeated Esc means, and the questions of the sidebar.
--
--   Esc            and nothing more for a moment: give the lead what is queued
--   Esc Esc        stop the lead's turn; what was queued goes back to the prompt
--   Esc Esc Esc    stop every workflow too
--
-- While the lead is idle the second Esc opens the rewind picker instead, and the
-- third still stops everything (handle_escape in controller.lua). Each function
-- returns the next state and what it decided; the controller turns decisions
-- into messages.

local queued_input = require("frontend.chat.queued_input")
local common = require("frontend.chat.common")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = {}

-- How close together the presses have to be.
M.ESCAPE_DELAY_MS = 600

local function clear_escape(state)
  return shallow_merge(state, { last_esc_ms = NIL_SENTINEL, escape_token = NIL_SENTINEL, escape_count = NIL_SENTINEL })
end

-- Remember that Esc was pressed `count` times, until the timer with this token
-- runs out. A later press starts a new timer and makes this one stale.
local function arm_escape(state, now_ms, count)
  local token = state.escape_token_seq + 1
  return shallow_merge(state, {
    last_esc_ms = now_ms, escape_token = token, escape_token_seq = token, escape_count = count,
  }), { kind = "schedule_escape_timeout", token = token, delay_ms = M.ESCAPE_DELAY_MS }
end

-- `turn_id` is given when the person was asked about that turn.
function M.hard_stop_lead(state, turn_id)
  return clear_escape((queued_input.restore(state))), { { kind = "hard_stop_lead", turn_id = turn_id } }
end

local function terminate_all(state)
  return clear_escape((queued_input.restore(state))), {
    { kind = "hard_stop_lead" }, { kind = "terminate_all_workflows" },
  }
end

-- How many times Esc was pressed just before, close enough to count.
function M.escape_count(state, now_ms)
  local in_time = state.escape_token ~= nil and now_ms - state.last_esc_ms <= M.ESCAPE_DELAY_MS
  return in_time and state.escape_count or 0
end

function M.escape(state, now_ms)
  local count = M.escape_count(state, now_ms)
  if count == 2 then return terminate_all(state) end
  if count == 0 then
    local armed, timer = arm_escape(state, now_ms, 1)
    return armed, { timer }
  end
  local stopped, decisions = M.hard_stop_lead(state)
  local armed, timer = arm_escape(stopped, now_ms, 2)
  return armed, { decisions[1], timer }
end

-- The second Esc opened the rewind picker. It counts for the third.
function M.arm_rewind(state, now_ms)
  local armed, timer = arm_escape(state, now_ms, 2)
  return armed, { timer }
end

function M.escape_timeout(state, token)
  if token ~= state.escape_token then return state, {} end
  local steer = state.escape_count == 1 and state.queued_entry_id ~= nil
  return clear_escape(state), steer and { { kind = "steer_queued" } } or {}
end

-- The person confirmed the question in this popup. What it asked about may have
-- ended in the meantime.
function M.confirm_termination(state, popup)
  if popup.scope == "all" then return terminate_all(state) end
  local run = state.runs[popup.run_id]
  if not run or run.completed_at_ms then return state, {} end
  if run.principal ~= "lead" then return state, { { kind = "terminate_workflow", run_id = popup.run_id } } end
  if popup.turn_id ~= state.active_turn_id then return state, {} end
  return M.hard_stop_lead(state, popup.turn_id)
end

return M
