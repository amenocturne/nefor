-- A keyed text suffix is only safe if the rest of the displayed tree agrees.
local M = {}

local function compare(old, new, change)
  if old == new then return true end
  if type(old) ~= "table" or type(new) ~= "table" then return false end
  local field = (new.kind == "markdown" and "source") or (new.kind == "text" and "content")
  for key, value in pairs(new) do
    local before = old[key]
    if key == field and before ~= value and old.kind == new.kind and old.key == new.key
        and type(new.key) == "string" and type(before) == "string" and type(value) == "string"
        and #value > #before and value:sub(1, #before) == before and not change.key then
      change.key, change.text = new.key, value:sub(#before + 1)
    elseif not compare(before, value, change) then
      return false
    end
  end
  for key in pairs(old) do if new[key] == nil then return false end end
  return true
end

function M.update(old, root)
  local append = { kind = "append" }
  if compare(old, root, append) then
    if append.key then return append end
  else
    return { kind = "view", root = root }
  end
end

return M
