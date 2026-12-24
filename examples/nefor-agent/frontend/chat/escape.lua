-- What Esc does, and everything that stops work: /stop, and the sidebar's
-- question whether to terminate.
--
-- Esc closes or leaves one thing at a time. With nothing to close, it counts how
-- often it is pressed within a moment:
--
--   Esc            give the lead what is queued, once no second Esc follows
--   Esc Esc        while the lead works: stop its turn, and put what was queued
--                  back into the prompt; while it is idle: go back to an earlier
--                  prompt
--   Esc Esc Esc    stop every workflow too
--
-- Each press that counts starts a timer, which forgets the presses. Its token
-- goes into `state.escape_token`, so that only the latest timer has a say.

local chat_protocol = require("nefor.chat_protocol")
local graph_protocol = require("nefor.graph_protocol")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local conversations = require("frontend.chat.conversations")
local questions = require("frontend.chat.questions")
local queued_input = require("frontend.chat.queued_input")
local transcript = require("frontend.chat.transcript")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL
local publish = common.publish

local M = {}

-- How close together the presses have to be.
local DELAY_MS = 600

-- === Stopping ===

local function forget_presses(state)
  return shallow_merge(state, { last_esc_ms = NIL_SENTINEL, escape_token = NIL_SENTINEL, escape_count = NIL_SENTINEL })
end

-- `turn_id` is given when the person was asked about that turn.
local function stop_lead(state, turn_id)
  state = transcript.close_lead_unit(forget_presses((queued_input.restore(state))))
  return transcript.flush_graph_results(state), {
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
  local in_time = state.escape_token ~= nil and now_ms - state.last_esc_ms <= DELAY_MS
  return in_time and state.escape_count or 0
end

-- Remember that Esc was pressed `count` times. Also returns the timer.
local function remember_presses(state, now_ms, count)
  local token = state.escape_token_seq + 1
  return shallow_merge(state, {
    last_esc_ms = now_ms, escape_token = token, escape_token_seq = token, escape_count = count,
  }), { kind = "dispatch_after", delay_ms = DELAY_MS, body = chat_protocol.escape_timeout { token = token } }
end

function M.timeout(msg, state)
  if msg.token ~= state.escape_token then return state, {} end
  local steer = state.escape_count == 1 and state.queued_entry_id ~= nil
  return forget_presses(state), steer and { publish(chat_protocol.nudged {}) } or {}
end

-- === One press ===

-- Close or leave what is in the way. Returns nothing when nothing is.
local function closed_something(state, before)
  local popup = state.popup
  local variant = popup and popup.variant
  if variant == "info" or variant == "warning" or variant == "error" then
    return shallow_merge(state, { popup = NIL_SENTINEL }), {}
  elseif variant == "tool_permission" then
    return questions.answer(state, false)
  elseif variant == "rewind_picker" then
    local closed = shallow_merge(state, { popup = NIL_SENTINEL })
    -- The second Esc opened this. A third one means to stop everything.
    if before == 2 then return stop_everything(closed) end
    return forget_presses(closed), {}
  elseif popup or #state.toasts > 0 then
    return shallow_merge(state, { popup = NIL_SENTINEL, toasts = {} }), {}
  end

  -- The rewind was asked for and can't be taken back; wait for the answer.
  if state.rewind_request then return state, {} end
  if state.focus == "sidebar" then return shallow_merge(state, { focus = "prompt" }), {} end
  if state.completion then return shallow_merge(state, { completion = NIL_SENTINEL }), {} end
  if state.history_cursor then
    return shallow_merge(state, { input_value = "", history_cursor = NIL_SENTINEL }), {}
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
    local waiting, timer = remember_presses(state, now, 1)
    return waiting, { timer }
  end
  local idle = not state.awaiting_answer and not state.active_turn_id
  if idle then
    local waiting, timer = remember_presses(state, now, 2)
    return shallow_merge(waiting, { popup = rewind_picker(state) }), { timer }
  end
  local stopped, stop = stop_lead(state)
  local waiting, timer = remember_presses(stopped, now, 2)
  return waiting, { stop[1], timer }
end

return M
