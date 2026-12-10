-- The repository tests' hook into this config. A test names a Lua file in
-- NEFOR_TEST_EXAMPLE_FIXTURE that returns `function(moment, value)`; init.lua
-- and chat/init.lua call it at named moments and use what it returns. A test
-- that needs to change a library's behaviour patches the library at
-- "composition-start". Without the variable, every moment returns its value.
local M = {}

function M.run(phase, value)
  local path = os.getenv("NEFOR_TEST_EXAMPLE_FIXTURE")
  if not path then return value end
  local hook = assert(loadfile(path))()
  assert(type(hook) == "function", "example fixture must return a function")
  return hook(phase, value)
end

return M
