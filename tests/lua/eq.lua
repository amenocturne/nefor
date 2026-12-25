-- eq(actual, expected, what): raises an error when two values aren't the same. Tables are
-- compared by what is in them. `what` begins the message.
--
--   local eq = dofile(_repo_root .. "/tests/lua/eq.lua")
local function show(value)
  return type(value) == "table" and nefor.json.encode(value) or tostring(value)
end

local function same(a, b)
  if type(a) ~= "table" or type(b) ~= "table" then return a == b end
  for key, value in pairs(a) do
    if not same(value, b[key]) then return false end
  end
  for key in pairs(b) do
    if a[key] == nil then return false end
  end
  return true
end

return function(actual, expected, what)
  if not same(actual, expected) then
    error((what and what .. ": " or "") .. "expected " .. show(expected) .. ", got " .. show(actual), 2)
  end
end
