-- Advertise schemas in toolset order. Only request-local names belong in
-- run-tool's exclusion list, not the registered tools we also described.
local model = require("runtime.mag-model-turn")
local tool = require("libs.tool")
local json = require("nefor.json_copy")
local uuid = require("core.envelope").uuid_lite
local M = { prepare = require("runtime.mag-stock-feedback") }

function M.surface(settings, fire, deps)
  local params = fire.params
  local policy = settings.policy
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
  local local_names = nefor.json.mark_array({})
  for i, spec in ipairs(specs) do local_names[i] = spec.name end
  local described = {}
  for _, spec in ipairs(tool.request_tool_specs(names, deps.catalog, specs, policy)) do
    described[spec.name] = spec
  end
  local ordered = nefor.json.mark_array({})
  for i, name in ipairs(names) do
    local spec = described[name] or deps.catalog[name]
    if not spec or spec.name ~= name or type(spec.owner) ~= "string" or spec.owner == ""
        or type(spec.parameters) ~= "table" then
      return nil, "missing registered tool specification: " .. name
    end
    ordered[i] = { name = name, owner = spec.owner, description = spec.description,
      parameters = spec.parameters, execution = spec.execution }
  end
  return { names = names, specs = ordered, request_local_tools = local_names }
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
