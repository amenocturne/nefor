-- The time in milliseconds, for the durations on screen and for notices that go away.
local M = {}

function M.now_ms()
  local year, month, day, hour, min, sec, ms = nefor.engine.now():match("^(%d+)-(%d+)-(%d+)T(%d+):(%d+):(%d+)%.(%d%d%d)")
  local date = { year = year, month = month, day = day, hour = hour, min = min, sec = sec, isdst = false }
  return os.time(date) * 1000 + tonumber(ms)
end

return M
