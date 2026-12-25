-- The file with the answer of an agent whose answer has a type. The agent writes it with its
-- ordinary tools, and it is in the folder where every agent may write.
local M = {}

-- Of the agent that this node is a part of, or nil and why not.
function M.path(node)
  local folder, problem = node.services.agent_folder(node.run_id, node.node_id)
  if not folder then return nil, problem end
  return folder .. "/answer.json"
end

return M
