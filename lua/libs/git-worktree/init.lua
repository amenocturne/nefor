-- Apply-time review of Git worktree nodes; there is no callable tool.
local approval = require("nefor.tool_approval")
local M = {}

function M.review(opts)
  local function default_decision(value)
    if type(value) == "function" then return value end
    local result, reason = value, nil
    if type(value) == "table" then result, reason = value[1], value[2] end
    local problem = approval.check_decision(result, reason)
    if problem then error("git-worktree review: " .. problem, 2) end
    return function() return result, reason end
  end
  local create, open = default_decision(opts.decide_create), default_decision(opts.decide_open)
  return {
    git_worktree_create = function(policy, args)
      if policy == approval.ReadOnly then return "denied", "it creates a Git worktree and a branch" end
      return create(args)
    end,
    git_worktree_open = function(policy, args)
      if policy == approval.ReadOnly then return "safe" end
      return open(args)
    end,
  }
end

return M
