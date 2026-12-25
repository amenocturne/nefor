-- How a turn runs: what the graph's author wrote, with what the run was started with filled
-- in, and the person's choice of a model that came with the prompt.
local approval = require("nefor.tool_approval")
local compaction = require("nefor.compaction_policy")

local M = {}

-- The settings of a turn, or an error for the author of the graph:
--
--   selection                     { provider, model, reasoning_effort, provider_options }
--   policy                        the approval policy of its tool calls
--   compaction_policy
function M.settings(firing)
  local params, run = firing.params, firing.context.model_snapshot
  if not run.profiles[params.model_profile] then
    return nil, ("model profile %q is absent from the run model_snapshot"):format(params.model_profile)
  end
  local policy, err = compaction.validate(run.compaction_policy)
  if not policy then return nil, err end
  return { selection = firing.input.value.selection, policy = approval.from_mag(params.tool_approval_policy),
    compaction_policy = policy }
end

return M
