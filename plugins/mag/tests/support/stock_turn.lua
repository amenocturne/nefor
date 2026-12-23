-- The process harness supplies gate advertisements and drives external replies.
-- Keep the private marker bytes intact until the manager takes a settlement.
return function(settlements, specs, translator, canonical_test_handle)
  local registered = {}
  for _, spec in ipairs(specs) do registered[spec.name] = true end
  -- Observe private bodies at admission without replaying them into the fold.
  local private, answered = {}, nil
  local mag = require("nodes.mag_process")({}, {
    publish = function(env)
      local sent = settlements.publish(env)
      if sent then private[env.body.fact.event_id] = env.body end
      return sent
    end,
  }, { wire_open = function() return true end })
  local actor = mag.node(require("nodes.model_turn"), registered)
  local queue
  local function enqueue(payload, target)
    assert(target == nil, "expected a broadcast")
    queue[#queue + 1] = payload
    return true
  end
  local engine = nefor.engine
  local send, try_send, deliver = engine.send, engine.try_send, engine.deliver
  -- What the config sends the process. Only the node's answers matter here.
  local function to_process(target, line)
    assert(target == "mag")
    local message = nefor.json.decode(line)
    if message.body.kind == "graph.node.done" then answered = message end
    return true
  end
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
    engine.try_send = enqueue
    engine.send = enqueue
    if source == "mag" then mag.from_plugin_lines { nefor.json.encode(body) }
    else enqueue(nefor.json.encode { type = "event", from = source, ts = "test", body = body }) end
    local i = 1
    while i <= #queue do
      local payload = queue[i]
      local env = nefor.json.decode(payload)
      local id = env.body.event_id
      local row = { event = env, private_append = private[id] }
      if id then private[id] = nil end
      rows[i] = row
      engine.send = enqueue
      actor.receive_msg { origin = "step", payload = payload }
      engine.send = send
      if env.body.kind == "graph.node.done.pending" then
        engine.deliver = to_process
        mag.receive_msg { origin = "step", payload = payload }
        engine.deliver = deliver
        row.done, answered = assert(answered), nil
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
    engine.try_send = try_send
    queue = nil
    assert(not next(private), "missing private settlement observation")
    assert(settlements.pending_count() == 0, "unconsumed private settlement")
    return rows
  end
end
