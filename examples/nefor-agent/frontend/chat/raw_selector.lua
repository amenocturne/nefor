-- Every tool call in the transcript has a number, so that `/raw 3` can show its
-- arguments and result as they were.

local tool_presentation = require("frontend.chat.tool_presentation")

local M = {}

function M.initial()
  return { next_number = 1 }
end

function M.assign(numbers)
  local number = (numbers or M.initial()).next_number
  return { next_number = number + 1 }, number
end

-- The call with this number, or with this id.
function M.resolve(entries, asked)
  local number = asked:match("^[1-9]%d*$") and tonumber(asked)
  local by_id
  for _, entry in ipairs(entries) do
    if entry.kind == "tool_call" then
      if number and entry.raw_number == number then return entry end
      if entry.id == asked then by_id = by_id or entry end
    end
  end
  return by_id
end

-- What `/raw ` completes to, the last call first.
function M.candidates(entries, typed)
  local found = {}
  for index = #entries, 1, -1 do
    local entry = entries[index]
    local number = entry.raw_number and tostring(entry.raw_number)
    if number and number:sub(1, #typed) == typed then
      found[#found + 1] = { name = "raw " .. number, hint = tool_presentation.title(entry) }
    end
  end
  return found
end

function M.hint(entry, shown)
  return ("  raw: %s (/raw %d to %s)"):format(shown and "visible" or "hidden", entry.raw_number, shown and "hide" or "reveal")
end

return M
