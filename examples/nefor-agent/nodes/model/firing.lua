-- Whose model a firing of `model-turn` means, and how it runs: what the graph's
-- author wrote, with what the run was started with filled in.
local approval = require("nefor.tool_approval")
local compaction = require("nefor.compaction_policy")

local M = {}

-- The settings of a turn, or an error for the author of the graph:
--
--   conversation_id, is_session   where it is written; the lead writes the session's own
--   selection                     { provider, model, reasoning_effort, provider_options }
--   policy                        the approval policy of its tool calls
--   compaction_policy, system
function M.settings(firing)
  local params, context = firing.params, firing.context
  local run = context.model_snapshot or {}

  -- The author names a model, or a profile of the run. The example's agents all name
  -- "current": the model the person had chosen when the run started.
  local source, effort = params, params.reasoning_effort
  if params.model_profile.present then
    local name = params.model_profile.value
    source = run.profiles and run.profiles[name]
    if not source then return nil, ("model profile %q is absent from the run model_snapshot"):format(name) end
    effort = { present = source.reasoning_effort ~= nil, value = source.reasoning_effort or "" }
  end
  local selection = { provider = source.provider, model = source.model, reasoning_effort = effort,
    provider_options = source.provider_options or {} }
  if selection.provider == "" or selection.model == "" then return nil, "model-turn requires a provider and model" end
  if effort.present and effort.value == "" then return nil, "invalid reasoning_effort binding" end
  -- A prompt from the lead's host brings the person's choice of that moment.
  if firing.input.constructor == "Begin" then selection = firing.input.value.selection end

  local session = context.conversation_id or firing.run_id
  local id = params.conversation_id or (session .. "/turns/" .. firing.run_id .. "/actors/" .. firing.node_id)
  if params.root_conversation then id = session end
  local is_session = id == session

  local policy, err = compaction.lower(is_session and run.compaction_policy or source.compaction_policy)
  if not policy then return nil, err end
  return { conversation_id = id, is_session = is_session, selection = selection,
    policy = approval.from_mag(params.tool_approval_policy), compaction_policy = policy, system = params.system }
end

return M
