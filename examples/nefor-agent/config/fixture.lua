-- Opt-in hook for the repository flow pack; stock startup has no hook.
local M = {}

function M.run(phase, value)
  local path = os.getenv("NEFOR_TEST_EXAMPLE_FIXTURE")
  if not path then return value end
  local hook = assert(loadfile(path))()
  assert(type(hook) == "function", "example fixture must return a function")
  return hook(phase, value)
end

return M
