-- A model firing can carry a whole batch of private tool results. Put only
-- a receipt on the log. The recipient takes the body once, at that row,
-- not synchronously in the sender's callback (which would overtake controls).
local envelope = require("core.envelope")
local conversation = require("nefor.conversation_protocol")
local node_actor = require("runtime.mag-node")

local fire = "mag.model_turn.pending"
local done = "graph.node.done.pending"

return function(host, settlements)
  local pending = {}

  local function post(from, kind, body)
    local token = envelope.uuid_lite()
    pending[token] = { from = from, kind = kind, body = body }
    local sent, err = envelope.checked_emit_as(from, nil, {
      kind = kind, token = token, run_id = body.run_id,
      node_id = body.node_id, firing_id = body.firing_id,
    })
    if not sent then
      pending[token] = nil
      error(err, 0)
    end
    return true
  end

  local function take(from, marker)
    local slot = pending[marker.token]
    if not slot or slot.from ~= from or slot.kind ~= marker.kind then return end
    pending[marker.token] = nil
    return slot.body
  end

  local function from_plugin(env)
    if env.body.kind == "mag.model_turn" then return post(host, fire, env.body) end
    return settlements.publish(env)
  end

  local function stock_node_actor(node, deps)
    local function publish(body)
      if body.kind == "graph.node.done" then
        -- Snapshot before returning control to the actor: its next signal
        -- may change the state that supplied the completion metadata.
        return post(node.name, done, nefor.json.decode(nefor.json.encode(body)))
      end
      if body.kind == conversation.fact_append.kind
          and settlements.publish { from = host, body = body } then return true end
      return envelope.emit_as(node.name, nil, body)
    end
    local function resolve(body, from)
      if body.kind == fire then return take(from, body) end
      return body
    end
    return node_actor(node, deps, publish, resolve)
  end

  local function to_plugin(env)
    if env.body.kind ~= done then return env end
    local body = take(env.from, env.body)
    if body then return { type = env.type, from = env.from, ts = env.ts, body = body } end
  end

  return { from_plugin = from_plugin, stock_node_actor = stock_node_actor, to_plugin = to_plugin }
end
