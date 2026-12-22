-- Say what changed between two views. A child that is the same as before is
-- sent as "kept", so a clock tick sends one row and not the transcript. When
-- the only change is text added to one keyed widget, send just that text.
local M = {}

local KEPT = { kind = "kept" }

local function same(old, new)
  if old == new then return true end
  if type(old) ~= "table" or type(new) ~= "table" then return false end
  for key, value in pairs(new) do if not same(old[key], value) then return false end end
  for key in pairs(old) do if new[key] == nil then return false end end
  return true
end

local function added_text(old, new)
  local field = (new.kind == "markdown" and "source") or (new.kind == "text" and "content")
  if not field or type(new.key) ~= "string" then return nil end
  local before, after = old[field], new[field]
  if type(before) ~= "string" or type(after) ~= "string" or #after <= #before
      or after:sub(1, #before) ~= before then return nil end
  for key, value in pairs(new) do if key ~= field and not same(old[key], value) then return nil end end
  for key in pairs(old) do if new[key] == nil then return nil end end
  return { kind = "append", key = new.key, text = after:sub(#before + 1) }
end

local function difference(old, new, changes)
  if old == new then return KEPT end
  if not old or old.kind ~= new.kind or old.key ~= new.key then
    changes.count = changes.count + 1
    return new
  end
  local node, own_change = {}, false
  local count = changes.count
  for field, value in pairs(new) do
    if field == "child" then
      node.child = difference(old.child, value, changes)
    elseif field == "children" then
      node.children = nefor.json.mark_array({})
      for i, child in ipairs(value) do node.children[i] = difference(old.children[i], child, changes) end
      own_change = own_change or #value ~= #old.children
    else
      node[field] = value
      own_change = own_change or not same(old[field], value)
    end
  end
  for field in pairs(old) do own_change = own_change or new[field] == nil end
  if own_change then
    changes.count = changes.count + 1
    changes.append = added_text(old, new)
  end
  return changes.count > count and node or KEPT
end

function M.update(old, root)
  local changes = { count = 0 }
  local node = difference(old, root, changes)
  if changes.count == 0 then return nil end
  if changes.count == 1 and changes.append then return changes.append end
  return { kind = "view", root = node }
end

return M
