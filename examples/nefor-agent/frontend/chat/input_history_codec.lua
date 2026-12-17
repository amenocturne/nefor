local M = {}

-- One-line escaping: `\` → `\\`, real `\n` → `\n` literal (two chars),
-- real `\r` → `\r`. Decode reverses. Together this guarantees every
-- entry fits on a single physical line regardless of newlines / tabs /
-- backslashes the user pasted. Cheaper than pulling in a JSON parser
-- (the TUI Lua VM doesn't expose nefor.json) and the format is
-- self-describing — a developer reading the file sees the obvious
-- shape.
function M.encode_line(text)
  if text == nil then return "" end
  local s = tostring(text)
  s = s:gsub("\\", "\\\\")
  s = s:gsub("\n", "\\n")
  s = s:gsub("\r", "\\r")
  return s
end

function M.decode_line(line)
  if line == nil then return nil end
  local out = {}
  local i = 1
  local n = #line
  while i <= n do
    local c = line:sub(i, i)
    if c == "\\" and i < n then
      local nxt = line:sub(i + 1, i + 1)
      if nxt == "n" then
        out[#out + 1] = "\n"; i = i + 2
      elseif nxt == "r" then
        out[#out + 1] = "\r"; i = i + 2
      elseif nxt == "\\" then
        out[#out + 1] = "\\"; i = i + 2
      else
        -- Unknown escape — keep verbatim. Future-proof against new
        -- escape kinds added by readers without breaking existing
        -- files.
        out[#out + 1] = c; i = i + 1
      end
    else
      out[#out + 1] = c; i = i + 1
    end
  end
  return table.concat(out)
end

return M
