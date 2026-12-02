local contract = require("nefor.mag_factory_approval")
local M = {}

function M.validate(decl)
  local problem = contract.problem(decl.approval, decl.params or {})
  if problem then return "declaration.approval: " .. problem end
end

function M.noop() return { kind = "noop" } end

function M.inert(noun)
  return { noun = noun, permission = M.noop(), judge = M.noop(), cancel = M.noop() }
end

return M
