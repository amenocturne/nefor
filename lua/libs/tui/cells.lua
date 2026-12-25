-- How wide a text is on the screen, for what has to be known before it is drawn. The
-- terminal knows it exactly, so whatever its layout can do is better left to it.
local M = {}

-- From here on are the letters of East Asia and nearly all emoji. They take two cells.
local FIRST_WIDE = 0x2E80

function M.width(text)
  local width = 0
  for _, letter in utf8.codes(text) do width = width + (letter < FIRST_WIDE and 1 or 2) end
  return width
end

-- With spaces after it, to fill a column.
function M.pad(text, width)
  return text .. (" "):rep(width - M.width(text))
end

return M
