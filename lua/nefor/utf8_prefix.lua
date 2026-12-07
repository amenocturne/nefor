-- The longest prefix of UTF-8 text that fits a byte budget without cutting a
-- character in half. A byte budget, not a grapheme or terminal-width limit.
--
-- Bytes already invalid in the input stay as they are; validating text that
-- arrived as arbitrary bytes is the caller's choice.
local M = {}

-- Returns the prefix and whether anything was cut off.
function M.take(text, max_bytes)
  assert(max_bytes >= 0, "utf8_prefix.take: max_bytes must not be negative")
  if #text <= max_bytes then return text, false end
  -- Walked by hand instead of utf8.offset(text, 0, i): Lua 5.5's utf8.offset
  -- raises when only continuation bytes precede i, and diagnostics passed
  -- here can hold any bytes. Only a lead byte at most three bytes back starts
  -- a character the budget cuts; continuation bytes after ASCII or in a
  -- longer run are not one character and are cut at the budget.
  for finish = max_bytes, math.max(0, max_bytes - 3), -1 do
    local next_byte = text:byte(finish + 1)
    if next_byte < 0x80 then break end
    if next_byte >= 0xC0 then return text:sub(1, finish), true end
  end
  return text:sub(1, max_bytes), true
end

return M
