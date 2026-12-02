-- Conservative recognizer for a stock, model-private Right feedback edge.
-- This is only a topology proof, never permission to discard a live value.
local M = {}
local HANDLE = "generic-tool.ToolHandle"
local MODEL = "nefor.model.Input"
local function endpoint(port)
  local e = port and port.endpoint
  return e and e.constructor == "ActorEndpoint" and e.value.id or nil
end
local function observes(port, sender, wire)
  return port and endpoint(port) == sender and port.wire == wire
end
local function name(value)
  return type(value) == "table" and value.name or nil
end

function M.stock_right_destination(topology, get_actor, operations, sender, declared_type_id)
  local actor = get_actor(sender)
  if not actor or actor.state == "dead" or actor.factory ~= "nefor.factory.run-tool" then return end
  for _, leaf in ipairs((topology.result and topology.result.leaves) or {}) do
    if observes(leaf.port, sender, HANDLE) then return end
  end
  for _, operation in pairs(operations or {}) do
    if observes(operation.on, sender, HANDLE) then return end
  end
  local edge
  for _, route in ipairs(topology.routes or {}) do
    if observes(route.from, sender, HANDLE) then
      -- Routing matches the sender and wire before running transforms; even
      -- a differently typed candidate edge rules out exclusive ownership.
      if edge then return end
      edge = route
    end
  end
  if not edge or edge.from.type_id ~= declared_type_id or name(edge.from.type) ~= "nefor.wire.ToolHandle" then return end
  local id = endpoint(edge.to)
  local receiver = id and get_actor(id)
  if not receiver or receiver.state == "dead" or receiver.factory ~= "nefor.factory.model-turn"
      or edge.to.wire ~= MODEL or name(edge.to.type) ~= "nefor.turn.ModelInput" then return end
  local input = receiver.input
  if not input or not observes(input, id, MODEL) or input.type_id ~= edge.to.type_id then return end
  local steps = edge.transforms or {}
  if #steps ~= 2 then return end
  local wrap, pack = steps[1], steps[2]
  if wrap.constructor ~= "EmptyNudgeRound" or pack.constructor ~= "Pack" then return end
  wrap, pack = wrap.value, pack.value
  if not wrap or not pack or name(wrap.feedback) ~= "nefor.wire.ToolHandle" or name(wrap.round) ~= "nefor.turn.Round"
      or pack.constructor ~= "Right" or name(pack.owner) ~= "nefor.turn.ModelInput"
      or name(pack.payload) ~= "nefor.turn.Round" then return end
  return id
end

return M
