-- What Esc does, and everything that stops work: /stop, and the sidebar's
-- question whether to terminate.
--
-- Esc closes or leaves one thing at a time. With nothing to close, it counts how often it is
-- pressed within a moment (`state.escapes`):
--
--   Esc            give the lead what is queued, once no second Esc follows
--   Esc Esc        while the lead works: stop its turn, and put what was queued
--                  back into the prompt; while it is idle: go back to an earlier
--                  prompt
--   Esc Esc Esc    stop every workflow too

local chat_protocol = require("nefor.chat_protocol")
local graph_protocol = require("nefor.graph_protocol")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local conversations = require("frontend.chat.conversations")
local questions = require("frontend.chat.questions")
local queued_input = require("frontend.chat.queued_input")
local transcript = require("frontend.chat.transcript")
local with = common.with
local NONE = common.NONE
local publish = common.publish

local M = { timeout_kind = "chat.escape_timeout" }

-- How close together the presses have to be.
local DELAY_MS = 600

-- === Stopping ===

function M.forget_presses(state)
  return with(state, { escapes = NONE })
end

-- `turn_id` is given when the person was asked about that turn.
local function stop_lead(state, turn_id)
  state = transcript.stop_running(M.forget_presses(queued_input.restore(state)))
  return transcript.show_held_results(state), {
    publish(chat_protocol.cancel_requested { drop_queued = true, turn_id = turn_id }),
  }
end

local function stop_everything(state)
  local stopped, effects = stop_lead(state)
  effects[2] = publish(chat_protocol.workflows_terminate_requested { scope = "all" })
  return stopped, effects
end

-- What /stop does.
function M.stop_turn(state)
  if not state.active_turn_id then return state, {} end
  return stop_lead(state, state.active_turn_id)
end

-- The person confirmed the question in this popup. What it asked about may have
-- ended in the meantime.
function M.confirm_termination(state, popup)
  if popup.scope == "all" then return stop_everything(state) end
  local run = state.runs[popup.run_id]
  if not run or run.completed_at_ms then return state, {} end
  if run.principal ~= "lead" then
    return state, {
      publish(chat_protocol.workflows_terminate_requested { scope = "one", run_id = popup.run_id }),
      publish(graph_protocol.kill_run { run_id = popup.run_id }),
    }
  end
  if popup.turn_id ~= state.active_turn_id then return state, {} end
  return stop_lead(state, popup.turn_id)
end

-- === Counting the presses ===

-- How many times Esc was pressed just before, close enough to count.
local function presses_before(state, now_ms)
  local escapes = state.escapes
  return escapes and now_ms - escapes.last_ms <= DELAY_MS and escapes.count or 0
end

local function remember_press(state, now_ms, count)
  return with(state, { escapes = { count = count, last_ms = now_ms } })
end

-- The time for a second press is over. `pressed_ms` says which press this is about.
function M.timeout(msg, state)
  local escapes = state.escapes
  if not escapes or escapes.count ~= 1 or escapes.last_ms ~= msg.pressed_ms then return state, {} end
  local steer = queued_input.queued(state) ~= nil
  return M.forget_presses(state), steer and { publish(chat_protocol.nudged {}) } or {}
end

-- === One press ===

-- Close or leave what is in the way. Returns nothing when nothing is.
local function closed_something(state, before)
  local popup = state.popup
  local variant = popup and popup.variant
  if variant == "info" or variant == "warning" or variant == "error" then
    return with(state, { popup = NONE }), {}
  elseif variant == "tool_permission" then
    return questions.answer(state, false)
  elseif variant == "rewind_picker" then
    local closed = with(state, { popup = NONE })
    -- The second Esc opened this. A third one means to stop everything.
    if before == 2 then return stop_everything(closed) end
    return M.forget_presses(closed), {}
  elseif popup or #state.toasts > 0 then
    return with(state, { popup = NONE, toasts = {} }), {}
  end

  -- The rewind was asked for and can't be taken back; wait for the answer.
  if state.rewind_request_id then return state, {} end
  if state.focus == "sidebar" then return with(state, { focus = "prompt" }), {} end
  if state.completion then return with(state, { completion = NONE }), {} end
  if state.history_cursor then
    return with(state, { input_value = "", history_cursor = NONE }), {}
  end
end

local function rewind_picker(state)
  local prompts, head = conversations.rewind_targets(state.conversations)
  return {
    variant = "rewind_picker",
    prompts = prompts,
    cursor = math.max(1, #prompts),
    expected_head = head,
  }
end

function M.pressed(_msg, state)
  local now = clock.now_ms()
  local before = presses_before(state, now)
  local next_state, effects = closed_something(state, before)
  if next_state then return next_state, effects end

  if before == 2 then return stop_everything(state) end
  if before == 0 then
    local timeout = { kind = M.timeout_kind, pressed_ms = now }
    return remember_press(state, now, 1), { common.later(DELAY_MS, timeout) }
  end
  local idle = not state.awaiting_answer and not state.active_turn_id
  if idle then return with(remember_press(state, now, 2), { popup = rewind_picker(state) }), {} end
  local stopped, stop = stop_lead(state)
  return remember_press(stopped, now, 2), stop
end

return M
