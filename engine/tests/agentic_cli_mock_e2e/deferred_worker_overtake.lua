-- In one order hold the worker's gate reply; in the other, let it reach the
-- worker and hold the next model request. Release only after MAG has received
-- the real deferred reply, so neither order depends on model or shell speed.
local function install(mag, gate, provider, overtake)
  local receive, from_mag = mag.receive_msg, mag.from_plugin_lines
  local step, step_done, worker_id, ack, released
  local worker_conversation, resume
  local prefix = "test-overtake:"

  local function trace(stage, id)
    local file = assert(io.open("overtake-trace", "a"))
    assert(file:write(stage, " ", id, "\n"))
    assert(file:close())
  end

  local function decode(text)
    local ok, value = pcall(nefor.json.decode, text)
    if ok and type(value) == "table" then return value end
  end

  -- Holding log rows and inserting a ping gives the fixture its own delivery order.
  local function advance_child()
    if resume and step_done then
      local entry = step_done
      step_done = nil
      receive(entry)
    end
  end

  if not overtake then
    local invoke = provider.receive_msg
    provider.receive_msg = function(entry, ...)
      local env = ack and not entry.historical and decode(entry.payload)
      local body = env and env.body
      if body and body.kind == "conversation.provider.invoke"
          and body.conversation_id == worker_conversation then
        assert(not resume)
        resume = function() invoke(entry) end
        trace("hold", ack)
        advance_child()
        return
      end
      return invoke(entry, ...)
    end
  end

  mag.receive_msg = function(entry, ...)
    local env = entry.origin == "step" and not entry.historical and decode(entry.payload)
    local b = env and type(env.body) == "table" and env.body
    -- The child's shell step finishes when the config's action actor
    -- answers MAG with its done.
    if b and step and b.kind == "graph.node.done" and b.node_id == step.node_id
        and b.firing_id == step.firing_id then
      assert(not step_done and not released)
      step_done = entry
      advance_child()
    elseif b and env.from == gate and b.kind == "tool.result"
        and b.completion_delivery == "async" and b.id == worker_id then
      assert(not ack and not released)
      ack = b.id
      if overtake then
        resume = function() receive(entry) end
        trace("hold", ack)
        advance_child()
      else
        receive(entry, ...)
      end
    elseif b and b.kind == "mag.deferred_reply" and ack and b.id == ack then
      trace("relay", b.id)
      receive(entry, ...)
      receive { origin = "step", payload = nefor.json.encode {
        type = "event", from = "overtake-fixture", ts = env.ts,
        body = { kind = "mag.ping", id = prefix .. b.id },
      } }
    else
      receive(entry, ...)
    end
  end

  mag.from_plugin_lines = function(lines)
    for _, line in ipairs(lines) do
      local b = decode(line) or {}
      if b.kind == "graph.node.shell_script" then
        assert(not step)
        step = { node_id = b.node_id, firing_id = b.firing_id }
      elseif b.kind == gate .. ".tool.invoke" and b.invocation.principal == "subagent" then
        assert(not worker_id)
        worker_id = b.invocation.capability_id
        worker_conversation = assert(b.invocation.conversation_id)
      elseif b.kind == "mag.pong" and ack and b.in_reply_to == prefix .. ack then
        -- MAG handles deferred ingress and ping sequentially on stdin. The
        -- real relay has been processed before the peer answers the barrier.
        local held = ack
        ack, released = nil, true
        trace("release", held)
        resume()
      end
    end
    from_mag(lines)
  end
end

local function actor(steps, name)
  for _, spec in ipairs(steps) do
    if spec.name == name then return spec end
  end
  error("overtake fixture cannot find actor: " .. name, 0)
end

local overtake = ...
return function(phase, steps)
  if phase == "actor-start" then
    local gate = "tool-gate"
    actor(steps, gate)
    install(actor(steps, "mag"), gate, actor(steps, "mock-plugin"), overtake)
  end
  return steps
end
