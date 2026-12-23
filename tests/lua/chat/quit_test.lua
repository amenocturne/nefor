-- Quitting: Ctrl+C twice within a moment, and what forgets the first press.
local chat = require("nefor.chat_protocol")
local quit = require("frontend.chat.quit")
local clock
tui = { now_ms = function() return clock end }

local function eq(actual, expected, message)
  if actual ~= expected then
    error((message or "values differ") .. ": expected " .. tostring(expected)
      .. ", got " .. tostring(actual), 2)
  end
end

local function press(state, now_ms)
  clock = now_ms
  return quit.ctrl_c({}, state)
end
local function timeout(state, token) return (quit.timeout({ token = token }, state)) end

local armed, effects = press({ toasts = {}, exit_token_seq = 0 }, 100)
eq(#effects, 1)
eq(effects[1].kind, "dispatch_after")
eq(effects[1].delay_ms, 600)
eq(effects[1].body.kind, chat.exit_timeout.kind)
eq(effects[1].body.token, 1)
eq(armed.exit_token, 1)
eq(armed.last_ctrl_c_ms, 100)
eq(armed.toasts[1].text, "Press Ctrl+C twice to exit")
eq(armed.toasts[1].ttl_ms, 3000)

local exited, exit_effects = press(armed, 650)
eq(exit_effects[1].body.kind, chat.interrupt_all.kind)
eq(exit_effects[2].kind, "exit")
eq(exited.exit_token, nil)
eq(#exited.toasts, 0)

eq(timeout(armed, 999), armed, "stale timeout preserves state identity")

local timed_out = timeout(armed, 1)
eq(timed_out.exit_token, nil)
eq(timed_out.last_ctrl_c_ms, nil)
eq(#timed_out.toasts, 1, "double-press timeout does not dismiss the longer-lived warning")

local reset = quit.reset(armed)
eq(reset.exit_token, nil)
eq(reset.last_ctrl_c_ms, nil)
eq(#reset.toasts, 0)
eq(#quit.reset(timed_out).toasts, 0,
  "an intervening action dismisses the warning after the latch expires")

local rearmed, rearm_effects = press(reset, 200)
eq(rearm_effects[1].kind, "dispatch_after")
eq(rearmed.exit_token, 2, "an intervening action makes the next Ctrl+C a fresh first press")

local late, late_effects = press(armed, 701)
eq(late_effects[1].kind, "dispatch_after")
eq(late.exit_token, 2, "a press after the deadline starts a fresh sequence")

print("quit_test: all assertions passed")
