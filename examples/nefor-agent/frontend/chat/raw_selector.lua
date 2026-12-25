-- Every tool call in the transcript has a number, so that `/raw 3` can show its arguments and
-- result as they were.
local tool_presentation = require("frontend.chat.tool_presentation")

local M = {}

-- The call with this number, or with this id.
function M.resolve(entries, asked)
  local with_id
  for _, entry in ipairs(entries) do
    if entry.raw_number and tostring(entry.raw_number) == asked then return entry end
    if entry.kind == "tool_call" and entry.id == asked then with_id = with_id or entry end
  end
  return with_id
end

-- What `/raw ` completes to, the last call first.
function M.candidates(state, typed)
  local entries, found = state.entries, {}
  for index = #entries, 1, -1 do
    local entry = entries[index]
    local number = entry.raw_number and tostring(entry.raw_number)
    if number and number:sub(1, #typed) == typed then
      local projection = tool_presentation.projection(state, entry)
      found[#found + 1] = { name = "raw " .. number, hint = tool_presentation.title(entry, projection) }
    end
  end
  return found
end

function M.hint(entry, shown)
  return ("  raw: %s (/raw %d to %s)"):format(shown and "visible" or "hidden", entry.raw_number,
    shown and "hide" or "reveal")
end

return M
