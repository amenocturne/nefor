-- Copies of JSON values. A list that `nefor.json.decode` made is marked as one, so that an
-- empty one is written as `[]` again and not as `{}`; a copy keeps the mark.

local M = {}

M.is_array = nefor.json.is_array

local function copy(value, copies)
  if type(value) ~= "table" then return value end
  if copies[value] then return copies[value] end
  local result = {}
  copies[value] = result
  for key, item in pairs(value) do result[key] = copy(item, copies) end
  if M.is_array(value) then nefor.json.mark_array(result) end
  return result
end

function M.copy(value)
  return copy(value, {})
end

-- Whether the keys of a table are 1, 2, 3 and so on, without a gap; also when it is empty.
function M.dense(value)
  if type(value) ~= "table" then return false end
  local count = 0
  for key in pairs(value) do
    if math.type(key) ~= "integer" or key < 1 then return false end
    count = count + 1
  end
  for index = 1, count do if value[index] == nil then return false end end
  return true
end

return M
