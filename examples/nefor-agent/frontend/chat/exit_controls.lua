-- Quitting with Ctrl+C takes two presses close together. The first one says so
-- in a toast.

local toast = require("libs.tui").widget.toast
local common = require("frontend.chat.common")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = {}

-- These two times are separate on purpose. The presses must come close
-- together so that nobody exits by accident; the warning stays up long enough
-- to be read. A late second press warns again instead of exiting.
M.DOUBLE_PRESS_DELAY_MS = 600
M.WARNING_TTL_MS = 3000
M.WARNING_TEXT = "Press Ctrl+C twice to exit"
local WARNING_ID = "ctrl-c-exit-warning"

-- The other toasts, and the warning.
local function split_toasts(state)
  local others, warning = {}, nil
  for _, shown in ipairs(state.toasts or {}) do
    if shown.id == WARNING_ID then warning = shown else others[#others + 1] = shown end
  end
  return others, warning
end

-- The loading screen draws no toasts, so it shows this text itself.
function M.warning_text(state, now_ms)
  local _, warning = split_toasts(state)
  if warning and not toast.is_expired(warning, now_ms) then return warning.text end
end

-- Forget the first press.
function M.reset(state)
  local others, warning = split_toasts(state)
  if not state.exit_token and not warning then return state end
  return shallow_merge(state, { exit_token = NIL_SENTINEL, last_ctrl_c_ms = NIL_SENTINEL, toasts = others })
end

-- Also returns what was decided: to quit, or to wait for the second press.
function M.press(state, now_ms)
  if state.exit_token and now_ms - state.last_ctrl_c_ms <= M.DOUBLE_PRESS_DELAY_MS then
    return M.reset(state), { kind = "exit" }
  end
  local token, toasts = state.exit_token_seq + 1, split_toasts(state)
  toasts[#toasts + 1] = {
    id = WARNING_ID, text = M.WARNING_TEXT, level = "warn", started_at_ms = now_ms, ttl_ms = M.WARNING_TTL_MS,
  }
  return shallow_merge(state, {
    exit_token = token, exit_token_seq = token, last_ctrl_c_ms = now_ms, toasts = toasts,
  }), { kind = "schedule_exit_timeout", token = token, delay_ms = M.DOUBLE_PRESS_DELAY_MS }
end

function M.timeout(state, token)
  if token ~= state.exit_token then return state end
  return shallow_merge(state, { exit_token = NIL_SENTINEL, last_ctrl_c_ms = NIL_SENTINEL })
end

return M
