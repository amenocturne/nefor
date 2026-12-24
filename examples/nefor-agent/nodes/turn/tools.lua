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
function M.offer(names, registered, compacts, typed)
  local list = nefor.json.mark_array
  local offer = { names = list({}), specs = list({}), request_only = list({}) }
  for _, name in ipairs(names) do
    if name == SELF_COMPACT.name then return nil, "configured tool conflicts with intrinsic self_compact" end
    if typed and (name == "write_output" or name == "submit_output") then
      return nil, "configured tool conflicts with intrinsic result tool: " .. name
    end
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

function M.add_result_tools(offer, output_schema)
  local specs = {
    { name = "write_output", owner = "mag-runtime", execution = { kind = "routed" },
      description =
        "Writes your result draft: the JSON value of your result for this assignment. It must match this schema:\n"
        .. nefor.json.encode(output_schema) .. "\n\n"
        .. "- new_string only: replaces the whole draft.\n"
        .. "- old_string and new_string: replaces the single exact occurrence of old_string. If it occurs zero or several times, the draft is unchanged and an error is returned.\n\n"
        .. "With validate: true, the saved draft is also checked against the schema and any problems are returned. Validation does not submit anything; an invalid draft stays saved so it can be fixed.",
      parameters = { type = "object", additionalProperties = false, required = { "new_string" },
        properties = {
          new_string = { type = "string", description = "Whole draft contents when old_string is absent, or literal replacement text for its unique match." },
          old_string = { type = "string", description = "Optional literal substring to replace. It must occur exactly once in the existing draft; zero or multiple matches fail without changing it." },
          validate = { type = "boolean", default = false, description = "Also check the saved draft against the schema. Defaults to false." },
        } } },
    { name = "submit_output", owner = "mag-runtime", execution = { kind = "routed" },
      description =
        "Submits your result draft and finishes the assignment. The draft is checked against the result schema. "
        .. "If it matches, it becomes your result and your work on this assignment ends. If not, nothing is submitted, "
        .. "the problems are returned, and you can fix the draft and submit again.\n\n"
        .. "Takes no arguments. It is accepted only as the only tool call in a response; alongside other calls it is rejected and the other calls still run.",
      parameters = { type = "object", additionalProperties = false, properties = {} } },
  }
  for i, tool in ipairs(specs) do
    table.insert(offer.names, #offer.names - #offer.specs + i, tool.name)
    table.insert(offer.specs, i, tool)
    table.insert(offer.request_only, i, tool.name)
  end
end

return M
