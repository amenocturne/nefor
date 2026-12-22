-- One prompt per line of the history file: a line break inside a prompt is
-- written as `\\n`, and a backslash as two.
local M = {}

function M.encode_line(text)
  return (text:gsub("\\", "\\\\"):gsub("\n", "\\n"):gsub("\r", "\\r"))
end

local WRITTEN = { n = "\n", r = "\r", ["\\"] = "\\" }

function M.decode_line(line)
  return (line:gsub("\\(.)", WRITTEN))
end

return M
