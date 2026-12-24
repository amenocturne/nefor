-- Quitting: at once with Ctrl+D or /quit, or with Ctrl+C pressed twice close
-- together. The first press says so in a toast.

local toast = require("libs.tui").widget.toast
local chat_protocol = require("nefor.chat_protocol")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = {}

-- These two times are separate on purpose. The presses must come close
-- together so that nobody exits by accident; the warning stays up long enough
-- to be read. A late second press warns again instead of exiting.
local DELAY_MS = 600
local WARNING_TTL_MS = 3000
M.WARNING_TEXT = "Press Ctrl+C twice to exit"
local WARNING_ID = "ctrl-c-exit-warning"

-- The other toasts, and the warning.
local function split_toasts(state)
  local others, warning = {}, nil
  for _, shown in ipairs(state.toasts) do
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

-- Quit at once: Ctrl+D and /quit do this.
function M.now(state)
  return state, { common.publish(chat_protocol.interrupt_all {}), { kind = "exit" } }
end

function M.ctrl_c(_msg, state)
  local now = clock.now_ms()
  if state.exit_token and now - state.last_ctrl_c_ms <= DELAY_MS then return M.now(M.reset(state)) end
  local token, toasts = state.exit_token_seq + 1, split_toasts(state)
  toasts[#toasts + 1] = {
    id = WARNING_ID, text = M.WARNING_TEXT, level = "warn", started_at_ms = now, ttl_ms = WARNING_TTL_MS,
  }
  return shallow_merge(state, {
    exit_token = token, exit_token_seq = token, last_ctrl_c_ms = now, toasts = toasts,
  }), { { kind = "dispatch_after", delay_ms = DELAY_MS, body = chat_protocol.exit_timeout { token = token } } }
end

-- No second press came in time.
function M.timeout(msg, state)
  if msg.token ~= state.exit_token then return state, {} end
  return shallow_merge(state, { exit_token = NIL_SENTINEL, last_ctrl_c_ms = NIL_SENTINEL }), {}
end

return M
