-- Run with Lua 5.4 from the scenario directory: lua test-tap.lua
-- The PTY flow separately requires real Engine overflow and process exit.
local log = { { payload = { ts = 0, body = { kind = "chat.input.submit", text = "Trigger mock overflow" } } } }

local function exercise(label, fail_at, failure, kind)
  local sends, dispatched = 0, 0
  local signals, trace = {}, {}
  local env = setmetatable({
    dispatch = function(entries)
      assert(entries == log)
      assert(signals[2] == "kill -CONT 123")
      assert(trace[2].kind == "fixture.mag_queue_burst")
      dispatched = dispatched + 1
    end,
    io = {
      open = function()
        return { write = function(_, body) trace[#trace + 1] = body end, flush = function() end }
      end,
      popen = function()
        return { read = function() return "123" end, close = function() return true end }
      end,
    },
    os = { execute = function(command) signals[#signals + 1] = command; return true end },
    nefor = {
      json = { encode = function(value) return value end, decode = function(value) return value end },
      engine = {
        deliver = function(peer)
          assert(peer == "mag")
          sends = sends + 1
          if sends == fail_at then error(failure, 0) end
        end,
        error_kind = function(err) if err == failure then return kind end end,
      },
    },
  }, { __index = _G })
  assert(loadfile("tap.lua", "t", env))()
  env.observe_dispatch()
  local ok, err = pcall(env.dispatch, log)
  assert(sends == (fail_at or 1026))
  assert(table.concat(signals, ",") == "kill -STOP 123,kill -CONT 123")
  if not fail_at or kind == "writer_closed" then
    assert(ok, label .. ": " .. tostring(err))
    assert(dispatched == 1)
    assert((trace[2].writer_closed == true) == (fail_at ~= nil))
  else
    assert(not ok and err == failure)
    assert(dispatched == 0 and #trace == 1)
  end
  print("PASS: " .. label)
end

exercise("writer open through final filler")
exercise("writer closed before final filler", 1025, {}, "writer_closed")
exercise("unrelated admission error propagates", 1025, {}, "unavailable")
exercise("untyped lookalike error propagates", 1025, "writer_closed")
