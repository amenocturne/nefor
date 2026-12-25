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
--
-- An error in a module's own code is a bug, and it fails the run of the node that it was
-- working for. All that a module does goes through the functions here, so this is the only
-- place that catches one.
local M = {}

local function answer_to(firing)
  return { kind = "graph.node.done", run_id = firing.run_id, node_id = firing.node_id, firing_id = firing.firing_id }
end

-- The nodes that a module works for. `publish` puts its messages on the bus.
function M.new(publish)
  local nodes = {}
  local runs = {} -- by run and id: { state, open, bug }, where `open` are the firings without an answer

  local function known(message)
    local run = runs[message.run_id]
    return run and run[message.node_id]
  end

  local function begun(firing)
    local run = runs[firing.run_id] or {}
    runs[firing.run_id] = run
    run[firing.node_id] = run[firing.node_id] or { open = {} }
    return run[firing.node_id]
  end

  local function forget(message)
    local run = runs[message.run_id]
    run[message.node_id] = nil
    if not next(run) then runs[message.run_id] = nil end
  end

  local function answer(firing, message)
    publish(message)
    local node = known(firing)
    if node then node.open[firing.firing_id] = nil end
  end

  -- === Answers ===

  -- `outputs` is a list of { wire, value }.
  function nodes.answer(firing, outputs)
    local message = answer_to(firing)
    message.outputs = nefor.json.mark_array(outputs)
    answer(firing, message)
  end

  -- The usual answer: one value.
  function nodes.done(firing, wire, value) nodes.answer(firing, { { wire = wire, value = value } }) end

  function nodes.fail(firing, reason)
    local message = answer_to(firing)
    message.error = reason
    answer(firing, message)
  end

  -- === Work ===

  local function fail_all(node)
    for _, firing in pairs(node.open) do nodes.fail(firing, node.bug) end
  end

  -- Do something for a node. If that raises, the node has a bug from now on, and every firing
  -- fails with it, also one that is still to come: MAG takes an error only as an answer.
  -- Returns the bug, for whoever shows it.
  local function work_for(node, id, work, ...)
    local ok, raised = pcall(work, node.state, ...)
    if ok then return end
    raised = tostring(raised)
    local reason = raised:match("^(.-)\nstack traceback:") or raised
    node.bug = ("step %q has a bug in its Lua code: %s"):format(id, reason)
    fail_all(node)
    return raised
  end

  local function fire(on, firing)
    local node = begun(firing)
    node.open[firing.firing_id] = firing
    if node.bug then return fail_all(node) end
    return work_for(node, firing.node_id, function()
      if node.state == nil then node.state = on.open(firing) end
      on.fire(node.state, firing)
    end)
  end

  local function retire(on, message)
    local node = known(message)
    forget(message)
    node.open = {}
    if on.retire and node.state ~= nil then return work_for(node, message.node_id, on.retire) end
  end

  local function hear(on, message)
    local first_bug
    for _, run in pairs(runs) do
      for id, node in pairs(run) do
        if not node.bug then first_bug = work_for(node, id, on.hear, message) or first_bug end
      end
    end
    return first_bug
  end

  -- What the module does with a message. `kinds` are those of its firings, and `on` has:
  --
  --   open(firing)             gives what a node remembers, when it is first asked. The others get it
  --   fire(node, firing)       answers a firing, at once or later
  --   interrupt(node), retire(node)   optional: the two of `graph.node.cancel`
  --   signal(node, name, message)     optional: what `mag.signal_node` tells a node
  --   hear(node, message)      optional: anything else on the bus. Every node hears it
  --   heard                    optional: the kinds of those messages, by kind. Without it, all
  local function act(kinds, on, message)
    if kinds[message.kind] then return fire(on, message) end
    if message.kind == "graph.node.cancel" or message.kind == "graph.node.signal" then
      local node = known(message)
      if not node then return end
      if message.reason == "retired" then return retire(on, message) end
      if node.bug then return end
      if message.kind == "graph.node.signal" then
        return on.signal and work_for(node, message.node_id, on.signal, message.name, message.message)
      end
      return on.interrupt and work_for(node, message.node_id, on.interrupt)
    end
    if on.hear and (not on.heard or on.heard[message.kind]) then return hear(on, message) end
  end

  -- The person and the log hear of a bug as of any other in the config: it is raised again.
  function nodes.receiver(kinds, on)
    return function(message)
      local bug = act(kinds, on, message)
      if bug then error(bug, 0) end
    end
  end

  return nodes
end

return M
