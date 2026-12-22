-- The process harness supplies gate advertisements and drives external replies.
-- Keep the private marker bytes intact until the manager takes a settlement.
return function(settlements, specs, translator, canonical_test_handle)
  local sources = {}
  for _, spec in ipairs(specs) do
    sources[#sources + 1] = { name = assert(spec.owner), tools = {
      { spec = function() return spec end },
    } }
  end
  -- Observe private bodies at admission without replaying them into the fold.
  local private = {}
  local relay = require("runtime.mag-relay")("mag", {
    publish = function(env)
      local sent = settlements.publish(env)
      if sent then private[env.body.fact.event_id] = env.body end
      return sent
    end,
  })
  local actor = require("runtime.mag-stock-turn")(relay.stock_node_actor, {
    projection = require("libs.model-context").new(require("libs.model-context-policy")), catalog = require("runtime.mag-catalog")(sources), settlement_ingress = settlements,
  })
  local queue
  local function enqueue(payload, target)
    assert(target == nil, "expected a broadcast")
    queue[#queue + 1] = payload
    return true
  end
  local send, try_send = nefor.engine.send, nefor.engine.try_send
  local request_fires = {}
  return function(source, body)
    if body.kind == "tool.result" or (body.invocation and body.invocation.tool_slot) then
      actor.receive_msg { origin = "step", payload = nefor.json.encode { type = "event", from = source, body = body } }
      return nefor.json.mark_array({})
    end
    local fire
    if body.kind == "mag.model_turn" then
      fire = { run_id = body.run_id, node_id = body.node_id, firing_id = body.firing_id }
    elseif body.kind == "conversation.provider.event" then
      fire = request_fires[body.request_id]
      request_fires[body.request_id] = nil
    end
    local rows = nefor.json.mark_array({})
    queue = {}
    nefor.engine.try_send = enqueue
    nefor.engine.send = enqueue
    local input = { type = "event", from = source, ts = "test", body = body }
    if source ~= "mag" or not relay.from_plugin(input) then enqueue(nefor.json.encode(input)) end
    local i = 1
    while i <= #queue do
      local payload = queue[i]
      local env = nefor.json.decode(payload)
      local id = env.body.event_id
      local row = { event = env, private_append = private[id] }
      if id then private[id] = nil end
      rows[i] = row
      nefor.engine.send = enqueue
      actor.receive_msg { origin = "step", payload = payload }
      nefor.engine.send = send
      if env.body.kind == "graph.node.done.pending" then
        row.done = assert(relay.to_plugin(env))
        row.request_fire = fire
      elseif env.from ~= "conversation-manager" then
        if env.body.kind == "conversation.provider.invoke.request" then
          request_fires[env.body.request_id] = fire
        end
        local result = canonical_test_handle(env.from, env.body, translator, payload)
        for _, event in ipairs(result.events) do enqueue(nefor.json.encode(event)) end
        row.delivered = result.delivered
      end
      i = i + 1
    end
    nefor.engine.try_send = try_send
    queue = nil
    assert(not next(private), "missing private settlement observation")
    assert(settlements.pending_count() == 0, "unconsumed private settlement")
    return rows
  end
end
