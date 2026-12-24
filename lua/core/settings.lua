-- Checks the options that a config gives a library, so that a mistake is named when
-- the config starts and not when the option is first used.

local M = {}

local function is_list_of_strings(value)
  if type(value) ~= "table" then return false end
  local count = 0
  for _ in pairs(value) do count = count + 1 end
  for i = 1, count do
    if type(value[i]) ~= "string" or value[i] == "" then return false end
  end
  return true
end

local function value_problem(value, expected)
  local kind, optional = expected:match("^(%a+)(%??)$")
  if value == nil and optional == "?" then return nil end
  if kind == "strings" then
    return not is_list_of_strings(value) and "must be a list of non-empty strings" or nil
  end
  if type(value) ~= kind then return "must be a " .. kind end
  if value == "" and optional == "" then return "must not be empty" end
end

-- The first problem of `options`, or nil. `types` has the type of each by name: what
-- `type` returns, or `strings` for a list of strings. One with a question mark can
-- be left out. A string that is needed can't be empty.
--
--   { model = "string", system = "string?", module_roots = "strings?" }
function M.problem(options, types)
  for name, expected in pairs(types) do
    local problem = value_problem(options[name], expected)
    if problem then return name .. " " .. problem end
  end
end

return M
