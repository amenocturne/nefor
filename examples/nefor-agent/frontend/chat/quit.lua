-- Quitting: at once with Ctrl+D or /quit, or with Ctrl+C pressed twice close together. The
-- first press says so in a toast.
local chat_protocol = require("nefor.chat_protocol")
local common = require("frontend.chat.common")
local clock = require("frontend.chat.clock")
local toasts = require("frontend.chat.toasts")
local with = common.with

local M = {}

-- The two presses must come close together so that nobody quits by accident; the warning
-- stays long enough to be read. A late second press warns again instead of quitting.
local DELAY_MS = 600
local WARNING_TTL_MS = 3000
local WARNING_TEXT = "Press Ctrl+C twice to exit"
local WARNING_ID = "ctrl-c-exit-warning"

-- The loading screen draws no toasts, so it shows this text itself.
function M.warning_text(state, now_ms)
  local pressed_ms = state.last_ctrl_c_ms
  return pressed_ms and now_ms - pressed_ms < WARNING_TTL_MS and WARNING_TEXT or nil
end

-- Forget the first press.
function M.reset(state)
  if not state.last_ctrl_c_ms then return state end
  return with(toasts.drop(state, "id", WARNING_ID), { last_ctrl_c_ms = common.NONE })
end

-- Quit at once.
function M.now(state)
  return state, { common.publish(chat_protocol.interrupt_all {}), { kind = "exit" } }
end

function M.ctrl_d(_msg, state) return M.now(state) end

function M.ctrl_c(_msg, state)
  local now = clock.now_ms()
  local again = state.last_ctrl_c_ms and now - state.last_ctrl_c_ms <= DELAY_MS
  if again then return M.now(M.reset(state)) end
  state = toasts.add(state, { id = WARNING_ID, text = WARNING_TEXT, level = "warn", ttl_ms = WARNING_TTL_MS })
  return with(state, { last_ctrl_c_ms = now }), {}
end

return M
