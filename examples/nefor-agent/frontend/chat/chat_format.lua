-- Values as text: tables, times, token counts.
local error_value = require("nefor.error")
local sorted_keys = require("frontend.chat.common").sorted_keys

local M = {}

-- A value the way JSON writes it, two spaces per level, keys in order.
function M.pretty_json(value, level)
  local kind = type(value)
  if kind == "number" or kind == "boolean" then return tostring(value) end
  if kind ~= "table" then return ("%q"):format(tostring(value)) end
  if next(value) == nil then return "{}" end

  level = level or 0
  local indent, lines = ("  "):rep(level + 1), {}
  local is_list = #value > 0
  for i, item in ipairs(value) do lines[i] = indent .. M.pretty_json(item, level + 1) end
  for _, key in ipairs(is_list and {} or sorted_keys(value)) do
    lines[#lines + 1] = ("%s%q: %s"):format(indent, key, M.pretty_json(value[key], level + 1))
  end
  local open, close = is_list and "[" or "{", is_list and "]" or "}"
  return open .. "\n" .. table.concat(lines, ",\n") .. "\n" .. ("  "):rep(level) .. close
end

-- === Durations ===
--
-- Three ways to write one, by the room there is.

-- Always three columns, so that the rows of the sidebar line up: `05s`, `12m`, `03h`, `02d`.
function M.short_duration_ms(ms)
  local seconds = math.max(0, math.floor(ms / 1000))
  if seconds < 100 then return ("%02ds"):format(seconds) end
  if seconds < 100 * 60 then return ("%02dm"):format(seconds // 60) end
  if seconds < 100 * 3600 then return ("%02dh"):format(seconds // 3600) end
  return ("%02dd"):format(math.min(99, seconds // 86400))
end

local UNITS = {
  { suffix = "d", seconds = 86400 }, { suffix = "h", seconds = 3600 }, { suffix = "m", seconds = 60 },
  { suffix = "s", seconds = 1 },
}

-- The two largest units, under an answer and while the lead thinks: `850ms`, `42s`, `3m12s`,
-- `2h5m`.
function M.humanize_duration_ms(ms)
  if ms < 1000 then return math.floor(ms) .. "ms" end
  local left, parts = math.floor(ms / 1000), {}
  for _, unit in ipairs(UNITS) do
    if left >= unit.seconds and #parts < 2 then
      parts[#parts + 1] = left // unit.seconds .. unit.suffix
      left = left % unit.seconds
    end
  end
  return table.concat(parts)
end

-- Every unit down to seconds, for a finished workflow: `42s`, `07m 12s`, `01h 00m 05s`.
function M.format_wall_clock_duration_ms(ms)
  local seconds = math.floor(ms / 1000)
  if seconds < 60 then return seconds .. "s" end
  local text = ("%02dm %02ds"):format(seconds // 60 % 60, seconds % 60)
  if seconds >= 3600 then text = ("%02dh "):format(seconds // 3600 % 24) .. text end
  if seconds >= 86400 then text = ("%02dd "):format(seconds // 86400) .. text end
  return text
end

-- === Text ===

-- What someone says to the person. An actor of the config may pass on the error it got, which
-- is a table: { code, message, detail }.
function M.message_text(value)
  if type(value) == "table" then return error_value.display(value) end
  return value and tostring(value)
end

function M.humanize_tokens(count)
  if count < 1000 then return tostring(count) end
  if count < 1000000 then return count // 1000 .. "k" end
  return ("%.1fM"):format(count / 1000000)
end

-- Make every line as long as the longest, so that a background color fills a rectangle.
function M.pad_block(text)
  local lines, width = {}, 0
  for line in (text:gsub("\n$", "") .. "\n"):gmatch("(.-)\n") do
    lines[#lines + 1] = line
    width = math.max(width, #line)
  end
  for i, line in ipairs(lines) do lines[i] = line .. (" "):rep(width - #line) end
  return table.concat(lines, "\n")
end

return M
