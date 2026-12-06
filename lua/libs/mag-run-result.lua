-- The terminal codec changes the wire, not the typed graph result.
local images = require("libs.action-image")
local model_context = require("nefor.image_media")
local json = require("nefor.json_copy")
local tool = require("nefor.tool_protocol")
local graph = require("nefor.graph_protocol")
local M = {}

local function text(x) return type(x) == "string" and x ~= "" end

local function walk(value, path, visit)
  if type(value) ~= "table" then return end
  if model_context.is_image_reference(value) then return visit(value, path) end
  local keys = {}
  for key in pairs(value) do keys[#keys + 1] = key end
  table.sort(keys, function(a, b)
    if type(a) ~= type(b) then return type(a) < type(b) end
    return a < b
  end)
  for _, key in ipairs(keys) do
    path[#path + 1] = key
    walk(value[key], path, visit)
    path[#path] = nil
  end
end

function M.references(result, bindings)
  if next(bindings) == nil then return end
  local refs = nefor.json.mark_array({})
  walk(result, {}, function(value, path)
    local binding = bindings[value.occurrence]
    if binding then
      refs[#refs + 1] = { path = nefor.json.mark_array(json.copy(path)), occurrence = value.occurrence,
        capability_id = binding.capability_id, tool_call_id = binding.tool_call_id }
    end
  end)
  if #refs > 0 then return refs end
end

local function same_reference(x, y)
  return model_context.is_image_reference(x) and x.occurrence == y.occurrence
    and x.media_type == y.media_type and x.filename == y.filename
end

local function materialize_direct(events, first, before, run_id, ref, value, route, route_index, source_name)
  local invocation = route.body.invocation
  if invocation.run_id ~= run_id or invocation.tool_call_id ~= ref.tool_call_id then
    return nil, "image reference does not match terminal invocation"
  end
  local original, original_index = images.unique(events, first, route_index, function(body, from)
    return from == "mag" and tool.has_addressed_kind(body.kind, tool.invoke)
      and body.id == ref.capability_id and body.file_approval ~= nil
  end)
  if not original then return nil, original_index end
  local authored = original.body.invocation
  if original.body.name ~= "read_image" or original.body.from ~= route.body.from
      or type(authored) ~= "table" or authored.capability_id ~= ref.capability_id
      or authored.run_id ~= run_id or authored.tool_call_id ~= ref.tool_call_id
      or authored.session_id ~= invocation.session_id or authored.run_scope ~= invocation.run_scope
      or authored.actor_id ~= invocation.actor_id or authored.conversation_id ~= invocation.conversation_id
      or authored.turn_id ~= invocation.turn_id then
    return nil, "image reference does not match original MAG invocation"
  end
  local reply, reply_index = images.unique(events, route_index + 1, before, function(body, from)
    return from == source_name and body.kind == tool.result.kind and body.id == route.body.id
  end)
  if not reply then return nil, reply_index end
  if reply.body.name ~= "read_image" or not same_reference(reply.body.output, value)
      or reply.body.error ~= nil or reply.body.error_code ~= nil then
    return nil, "image reference does not match direct result"
  end
  local output, source, source_index, request_index = images.resolve(events, before, value)
  if not output then return nil, source end
  if type(source) ~= "table" or source.name ~= source_name or source.id ~= route.body.id
      or request_index <= route_index or source_index >= reply_index then
    return nil, "image reference does not match source invocation"
  end
  return output
end

local function materialize(events, first, before, run_id, ref, value)
  local direct, direct_index, source_name
  for i = first, before - 1 do
    local ev = events[i]
    local source = ev and images.direct_route(ev.body, ev.decoded.from)
    if source and ev.body.id == ref.capability_id then
      if direct then return nil, "duplicate image reference evidence" end
      direct, direct_index, source_name = ev, i, source
    end
  end
  if direct then return materialize_direct(events, first, before, run_id, ref, value, direct, direct_index, source_name) end
  local gate, gate_index = images.unique(events, first, before, function(body)
    return body.kind == tool.result.kind and body.id == ref.capability_id and body.name == "read_image"
  end)
  if not gate then return nil, gate_index end
  local gate_name = gate.decoded.from
  local route, route_index = images.unique(events, first, gate_index, function(body, from)
    return from == gate_name and tool.has_addressed_kind(body.kind, tool.invoke)
      and body.caller_id == ref.capability_id
  end)
  if not route then return nil, route_index end
  local invocation = route.body.invocation
  -- A same-turn image is not interchangeable: the original gate route must
  -- bind the run, the exact capability invocation and the provider call.
  if route.body.name ~= "read_image" or not text(route.body.id) or type(invocation) ~= "table"
      or invocation.run_id ~= run_id or invocation.capability_id ~= ref.capability_id
      or invocation.tool_call_id ~= ref.tool_call_id or not same_reference(gate.body.output, value)
      or gate.body.error ~= nil or gate.body.error_code ~= nil then
    return nil, "image reference does not match terminal invocation"
  end
  local original, original_index = images.unique(events, first, before, function(body, from)
    return from == "mag" and body.kind == gate_name .. "." .. tool.invoke.kind
      and body.id == ref.capability_id and type(body.invocation) == "table"
      and body.invocation.run_id == run_id
  end)
  if not original then return nil, original_index end
  local authored = original.body.invocation
  if original_index >= route_index or original.body.name ~= "read_image"
      or authored.capability_id ~= ref.capability_id or authored.tool_call_id ~= ref.tool_call_id
      or authored.session_id ~= invocation.session_id or authored.run_scope ~= invocation.run_scope
      or authored.actor_id ~= invocation.actor_id or authored.conversation_id ~= invocation.conversation_id
      or authored.turn_id ~= invocation.turn_id then
    return nil, "image reference does not match original MAG invocation"
  end
  local routed_source_name = route.kind:sub(1, -#tool.invoke.kind - 2)
  local reply, reply_index = images.unique(events, first, gate_index, function(body, from)
    return from == routed_source_name and body.kind == tool.result.kind and body.id == route.body.id
  end)
  if not reply then return nil, reply_index end
  if reply_index <= route_index or not same_reference(reply.body.output, value)
      or reply.body.error ~= nil or reply.body.error_code ~= nil then
    return nil, "image reference does not match routed result"
  end
  local output, source, source_index = images.resolve(events, before, value)
  if not output then return nil, source end
  if type(source) ~= "table" or source.name ~= routed_source_name or source.id ~= route.body.id
      or source_index <= route_index or source_index >= reply_index then
    return nil, "image reference does not match source invocation"
  end
  return output
end

-- rows is the exact ordered log; index is the 1-based position of the terminal
-- itself. Returns a detached, decoded terminal body; never republishes it.
function M.read(rows, index)
  if math.type(index) ~= "integer" or index < 1 or index > #rows then return nil, "invalid terminal position" end
  local events = images.events(rows, index)
  local terminal = events[index]
  if not terminal or terminal.kind ~= graph.run_result.kind or terminal.decoded.from ~= "mag" then
    return nil, "not a MAG terminal result"
  end
  local body = json.copy(terminal.body)
  local refs, problem = body.image_references, nil
  if refs ~= nil and (not json.is_array(refs) or #refs == 0 or body.status ~= "completed" or not text(body.run_id)) then
    return nil, "invalid terminal image references"
  end
  local paths = {}
  for _, ref in ipairs(refs or {}) do
    if type(ref) ~= "table" or not json.is_array(ref.path) or #ref.path == 0
        or not text(ref.occurrence) or not text(ref.capability_id) or not text(ref.tool_call_id) then
      return nil, "invalid terminal image reference"
    end
    local parent, slot = body, "result"
    for _, key in ipairs(ref.path) do
      if type(parent[slot]) ~= "table" or not (text(key) or (math.type(key) == "integer" and key >= 1)) then
        return nil, "invalid terminal image path"
      end
      parent, slot = parent[slot], key
    end
    local value = parent[slot]
    if not model_context.is_image_reference(value) or value.occurrence ~= ref.occurrence or paths[value] then
      return nil, "missing or duplicate terminal image path"
    end
    -- If the path is a public ToolHandle output, independently check the
    -- result's own call identity, not just the identity on the reference.
    if slot == "output" and (parent.id ~= ref.tool_call_id or parent.name ~= "read_image") then
      return nil, "image reference does not match ToolHandle call"
    end
    paths[value] = true
    local output, err = materialize(events, terminal.producer_first, index, body.run_id, ref, value)
    if not output then return nil, err end
    parent[slot] = output
  end
  walk(body.result, {}, function() problem = "missing terminal image reference" end)
  if problem then return nil, problem end
  body.image_references = nil
  return body
end

return M
