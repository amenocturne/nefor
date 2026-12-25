-- The tools a model may call, and what the graph needs to run a call.
--
-- What a request tells the model of them is called the offer: { names, specs, request_only }.
-- `specs` describes those that no actor has registered, and `request_only` names them.
local uuid = require("core.envelope").uuid_lite

local M = {}

-- With a compaction policy a model can also shorten its own conversation
-- (compaction.lua). Workers have a tool with this name too (self_compact.lua), but the lead's
-- is done in its own node, so the request brings its schema.
local SELF_COMPACT = {
  name = "self_compact", owner = "mag-runtime",
  description = "Compact the current context after a context-usage notice has been received. Takes no arguments.",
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

-- A turn's calls for the node that runs them. Each says who asks: which conversation
-- the reply belongs to, and under which id the calls can be cancelled together.
function M.batch(node, turn)
  turn.cancel_group = uuid()
  local caller = { constructor = "Model", value = {
    actor_id = turn.firing.node_id, conversation_id = node.id, turn_id = turn.turn_id,
    provider = turn.selection.provider, model = turn.selection.model,
    cancel_group = turn.cancel_group, request_local_tools = turn.offer.request_only,
  } }
  local calls = nefor.json.mark_array({})
  for i, call in ipairs(turn.calls) do
    calls[i] = { id = call.id, name = call.name, args = call.args, caller = caller }
  end
  return { calls = calls }
end

return M
