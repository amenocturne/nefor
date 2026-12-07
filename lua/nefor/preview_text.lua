-- Preview-only byte budgets, not display columns or grapheme layout.
local utf8_prefix = require("nefor.utf8_prefix")
local M = {}
function M.clip(text, n)
  if text == nil then return "" end
  text = tostring(text):gsub("\n", " "):gsub("\r", " ")
  if #text <= n then return text end
  return utf8_prefix.take(text, math.max(0, n - 1)) .. "…"
end
return M
