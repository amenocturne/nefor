-- The provider compositor resolves registered names and adds policy text.
-- Only request-local tools need schemas here and exclusion from run-tool.
local model = require("runtime.mag-model-turn")
local json = require("nefor.json_copy")
local uuid = require("core.envelope").uuid_lite
local M = { prepare = require("runtime.mag-stock-feedback") }

function M.surface(settings, fire, deps)
  local params = fire.params
  if not model.list(params.tools) then return nil, "expected a list of tools" end
  local names = json.copy(params.tools)
  local specs = json.copy(params.tool_specs or {})
  for _, name in ipairs(names) do
    if name == "self_compact" then return nil, "configured tool conflicts with intrinsic self_compact" end
  end
  for _, spec in ipairs(specs) do
    if spec.name == "self_compact" then return nil, "configured tool conflicts with intrinsic self_compact" end
  end
  if settings.compaction_policy.kind == "Thresholds" then
    names[#names + 1] = "self_compact"
    specs[#specs + 1] = {
      name = "self_compact", owner = "mag-runtime", execution = { kind = "routed" },
      description = "Compact the current context after a context-usage notice has been received. Takes no arguments. Do not combine with submit_output.",
      parameters = { type = "object", properties = {}, additionalProperties = false },
    }
  end
  local defined = {}
  for _, spec in ipairs(specs) do defined[spec.name] = spec end
  local available = nefor.json.mark_array({})
  local local_names = nefor.json.mark_array({})
  local local_specs = nefor.json.mark_array({})
  -- The gate keeps the full allowlist, but stale entries have nothing to advertise.
  for _, name in ipairs(names) do
    local registered = deps.catalog[name]
    local spec = registered or defined[name]
    if spec ~= nil then
      if type(spec) ~= "table" or spec.name ~= name or not model.identifier(spec.owner)
          or type(spec.parameters) ~= "table" then
        return nil, "missing registered tool specification: " .. tostring(name)
      end
      if registered and defined[name] and defined[name].owner ~= registered.owner then
        return nil, "conflicting tool owner: " .. name
      end
      available[#available + 1] = name
      if not registered then
        local_names[#local_names + 1] = name
        local_specs[#local_specs + 1] = { name = name, owner = spec.owner, description = spec.description,
          parameters = spec.parameters, execution = spec.execution }
      end
    end
  end
  return { names = available, specs = local_specs, request_local_tools = local_names }
end

function M.metadata(node, turn)
  local refs = nefor.json.mark_array({})
  for i, call in ipairs(turn.calls) do
    refs[i] = { index = i, conversation_id = node.id, tool_call_id = call.id }
  end
  turn.cancel_group = uuid()
  return { tool_result_refs = refs, cancel_group = turn.cancel_group, tool_batch_context = {
    conversation_id = node.id, turn_id = turn.turn_id,
    provider = turn.selection.provider, model = turn.selection.model,
    request_local_tools = turn.surface.request_local_tools,
  } }
end

return M
