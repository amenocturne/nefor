-- What the actors that answer nodes have in common.
--
-- MAG asks for a node's work with a firing. Its kind is the `run.send` of the
-- node's declaration (declarations.json), and it says
--
--   run_id, node_id, firing_id   which node of which run, and which of its firings
--   params                       what the author of the graph wrote for the node
--   input                        the value that arrived
--   context                      the run: its session, conversation, agent and models
--
-- Every firing gets one answer: what the node gives, or an error, which fails the run. A
-- node can give a value on each of its wires, and also nothing, when the graph has nothing
-- to do because of this firing. A `graph.node.cancel` says one of two things:
--
--   interrupt   the run is interrupted. What is being worked on should end now,
--               and still needs its answer.
--   retired     the node is gone. Nobody waits for an answer any more.
--
-- A node that a graph goes back to is the same node, so what it must remember
-- between two firings is kept by run and node, until it is retired.
local M = {}

-- `outputs` is a list of { wire, value }.
function M.answered(firing, outputs)
  return { kind = "graph.node.done", run_id = firing.run_id, node_id = firing.node_id, firing_id = firing.firing_id,
    outputs = nefor.json.mark_array(outputs) }
end

-- The usual answer: one value.
function M.done(firing, wire, value)
  return M.answered(firing, { { wire = wire, value = value } })
end

function M.failed(firing, message)
  return { kind = "graph.node.done", run_id = firing.run_id, node_id = firing.node_id, firing_id = firing.firing_id,
    error = message }
end

-- What a module does with firings of `kinds`:
--
--   on.open(firing)        what a node remembers, when it is first asked
--   on.fire(node, firing)  answer a firing, at once or later
--   on.interrupt(node), on.retire(node)    optional: the two of `graph.node.cancel`
--   on.signal(node, name, message)    optional: what `mag.signal_node` tells a node
--
-- Returns a function for every message.
function M.receiver(kinds, on)
  local runs = {}

  local function forget(run_id, node_id)
    local nodes = runs[run_id]
    nodes[node_id] = nil
    if not next(nodes) then runs[run_id] = nil end
  end

  local function known(body)
    local nodes = runs[body.run_id]
    return nodes and nodes[body.node_id]
  end

  return function(body)
    if kinds[body.kind] then
      local nodes = runs[body.run_id] or {}
      runs[body.run_id] = nodes
      if not nodes[body.node_id] then nodes[body.node_id] = on.open(body) end
      on.fire(nodes[body.node_id], body)
    elseif body.kind == "graph.node.cancel" then
      local node = known(body)
      if not node then return end
      if body.reason == "retired" then
        forget(body.run_id, body.node_id)
        if on.retire then on.retire(node) end
      elseif on.interrupt then
        on.interrupt(node)
      end
    elseif body.kind == "graph.node.signal" and on.signal then
      local node = known(body)
      if node then on.signal(node, body.name, body.message) end
    end
  end
end

return M
