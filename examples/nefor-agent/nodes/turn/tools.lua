-- The tools a model may call, and what the graph needs to run a call.
--
-- What a request tells the model of them is called the offer: { names, specs, request_only }.
-- `specs` describes those that no actor has registered, and `request_only` names them.
local uuid = require("core.envelope").uuid_lite

local M = {}

-- With a compaction policy a model can also shorten its own conversation
-- (compaction.lua). No tool source has this one, so the request brings its schema.
local SELF_COMPACT = {
  name = "self_compact", owner = "mag-runtime", execution = { kind = "routed" },
  description = "Compact the current context after a context-usage notice has been received. Takes no arguments. Do not combine with submit_output.",
  parameters = { type = "object", properties = {}, additionalProperties = false },
}

-- The names of the tools of `sources`, without those that only workflows have.
function M.registered(sources)
  local names = {}
  for _, source in ipairs(sources) do
    for _, definition in ipairs(source.tools) do
      if not definition.workflow_only then names[definition.name] = true end
    end
  end
  return names
end

-- What a request offers of the tools a graph names. The gate checks every call
-- against the whole list; a name nobody registered has nothing to offer.
function M.offer(names, registered, compacts)
  local list = nefor.json.mark_array
  local offer = { names = list({}), specs = list({}), request_only = list({}) }
  for _, name in ipairs(names) do
    if name == SELF_COMPACT.name then return nil, "configured tool conflicts with intrinsic self_compact" end
    if registered[name] then offer.names[#offer.names + 1] = name end
  end
  if compacts then
    offer.names[#offer.names + 1] = SELF_COMPACT.name
    offer.specs[1], offer.request_only[1] = SELF_COMPACT, SELF_COMPACT.name
  end
  return offer
end

-- Goes with a turn's calls to the node that runs them: which conversation they are
-- from, and under which id they can be cancelled together.
function M.batch(node, turn)
  local refs = nefor.json.mark_array({})
  for i, call in ipairs(turn.calls) do
    refs[i] = { index = i, conversation_id = node.id, tool_call_id = call.id }
  end
  turn.cancel_group = uuid()
  return { tool_result_refs = refs, cancel_group = turn.cancel_group, tool_batch_context = {
    conversation_id = node.id, turn_id = turn.turn_id,
    provider = turn.selection.provider, model = turn.selection.model,
    request_local_tools = turn.offer.request_only,
  } }
end

return M
