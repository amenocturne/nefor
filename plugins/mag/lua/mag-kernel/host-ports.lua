local M = {}
local wire = "nefor.graph.Value"

function M.is_port(spec)
  return spec.factory == "nefor.factory.host-port" or spec.factory == "host-port"
end

local function owns_endpoint(spec, port)
  local endpoint = type(port) == "table" and port.endpoint
  return type(endpoint) == "table" and endpoint.constructor == "ActorEndpoint"
    and type(endpoint.value) == "table" and endpoint.value.id == spec.id
end

function M.compile(actors)
  local inputs, outcomes, names, members = {}, {}, {}, {}
  for _, spec in ipairs(actors or {}) do
    if M.is_port(spec) then
      local params, input = spec.params, spec.input
      local output = type(spec.outputs) == "table" and spec.outputs[1]
      if type(params) ~= "table" or type(params.name) ~= "string" or params.name == ""
          or (params.direction ~= "input" and params.direction ~= "outcome") then
        return nil, "invalid host port declaration"
      end
      if names[params.name] then return nil, "duplicate host port name: " .. params.name end
      names[params.name] = true
      members[spec.id] = true
      if type(input) ~= "table" or type(output) ~= "table" or input.wire ~= wire or output.wire ~= wire
          or type(input.type) ~= "table" or input.type.kind ~= "product" or type(input.type.items) ~= "table"
          or #input.type.items ~= 2 or input.type.items[1].kind ~= "primitive"
          or input.type.items[1].name ~= "Int"
          or input.type_id ~= output.type_id then
        return nil, "host port needs a matching nefor.host.Packet input and output: " .. params.name
      end
      if not owns_endpoint(spec, input) then
        return nil, "host port input endpoint must belong to its own actor: " .. params.name
      end
      for _, declared_output in ipairs(spec.outputs) do
        if not owns_endpoint(spec, declared_output) then
          return nil, "host port output endpoint must belong to its own actor: " .. params.name
        end
      end
      if params.direction == "input" then
        inputs[params.name] = input
      else
        outcomes[spec.id] = params.name
      end
    end
  end
  return { inputs = inputs, outcomes = outcomes, members = members, occurrence = 0 }
end

function M.bind(ports, binding)
  if (next(ports.members) ~= nil) ~= (type(binding) == "string" and binding ~= "") then
    return false, "host ports and a non-empty host_binding must be supplied together"
  end
  ports.binding = binding
  return true
end

function M.deliver(ctx, session_id, binding, name, packet)
  local ports = ctx.host_ports
  if not ports or not ports.binding or session_id ~= ctx.session_id or binding ~= ports.binding then
    return { ok = false, error = "stale host binding" }
  end
  local input = ports.inputs[name]
  if not input then return { ok = false, error = "unknown host input" } end
  local actor = ctx.inventory.get(input.endpoint.value.id)
  if not actor or actor.state == "dead" then return { ok = false, error = "host input is unavailable" } end
  if type(packet) ~= "table" or math.type(packet.occurrence) ~= "integer" or packet.value == nil then
    return { ok = false, error = "invalid host packet" }
  end
  for key in pairs(packet) do
    if key ~= "occurrence" and key ~= "value" then return { ok = false, error = "invalid host packet" } end
  end
  local payload = { packet.occurrence, packet.value }
  local checked, validation = pcall(nefor.semantic_type.validate_value, input.type, payload)
  if not checked or not validation.ok then return { ok = false, error = "invalid host input value" } end
  if packet.occurrence <= 0 or packet.occurrence - 1 ~= ports.occurrence then return { ok = false, error = "stale host occurrence" } end
  ports.occurrence = packet.occurrence
  ctx.topology:initial({ to = input, semantic_type = input.type,
    semantic_type_id = input.type_id, content = { kind = wire, value = payload } })
  ctx.drain_topology()
  ctx.drain_operations()
  ctx.drain_topology()
  return { ok = true }
end

function M.observe(ctx, actor, output, emit)
  local ports = ctx.host_ports
  local name = ports and ports.outcomes[actor]
  if not name then return true end
  local packet = output.semantic_value or output.value
  if type(packet) ~= "table" or math.type(packet[1]) ~= "integer"
      or packet[1] < 0 or packet[1] > ports.occurrence then
    ctx.run_failed = { error = "host outcome refers to an unadmitted occurrence", failure = "host-port", from = actor }
    return false
  end
  emit({ kind = "mag.host.outcome", session_id = ctx.session_id, host_binding = ports.binding,
    port = name, packet = { occurrence = packet[1], value = packet[2] }, semantic_type_id = output.semantic_type_id, semantic_type = output.semantic_type })
  return true
end

return M
