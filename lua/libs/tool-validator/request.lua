local approval = require("nefor.tool_approval")

local M = {}

---@class ClassifierRequest
---@field policy 'ReadOnly' | 'Default'
---@field command string Exact stdin bytes, not a command for the receiver to run.

---@return ClassifierRequest
function M.new(policy, command)
  if not approval.is_policy(policy) then
    error("tool-validator.classify_command: unknown approval policy `" .. tostring(policy) .. "`", 0)
  end
  if type(command) ~= "string" or command == "" then
    error("there is no command text to classify", 0)
  end
  return { policy = policy, command = command }
end

return M
