-- Makes an actor out of what a file says of its node. The node's input is an enum and each
-- of its outputs has a wire, and MAG names both as the ports of the node. The file gives:
--
--   name             of the node. Its firings are `graph.node.<name>`, and its actor `mag-<name>`
--   outputs          the names of its outputs. The wire of an output X is `nefor.<name>.X`
--   open(node)       a graph has the node now
--   input.X(node, value)        a value has arrived at the port X
--   hears[kind](node, message)  a message of the bus. Every node of this type hears it
--   cancel(node)     a person stops the turn. What the node was asked it still answers
--   close(node)      the graph is gone, and nobody waits for an answer any more
--
-- `node` has the `config` that the author of the graph wrote, the `context` of the run, an
-- `id`, `run_id` and `node_id`, the `services` of this config (nodes/init.lua), and a `state`
-- that nobody else reads.
--
-- `open`, `cancel` and `close` return messages for the bus, or nothing. An input returns one
-- of these, and so does what is heard, except for `ask`:
--
--   nothing              the graph has nothing to do because of this
--   { Out = value, … }   what the node gives, by the names of its outputs
--   { ask = messages }   it asks on the bus, and gives something once it hears the answer
--   { fail = reason }    the graph or the config is wrong. The run fails and says why
local firings = require("nodes.node")

local function outputs_of(definition, given)
  local outputs = {}
  for _, name in ipairs(definition.outputs) do
    if given[name] ~= nil then
      outputs[#outputs + 1] = { wire = ("nefor.%s.%s"):format(definition.name, name), value = given[name] }
    end
  end
  return outputs
end

return function(definition)
  local module = { name = "mag-" .. definition.name, kinds = { ["graph.node." .. definition.name] = true } }

  function module.new(publish, services)
    -- The nodes there are, each with the firings that wait for an answer.
    local waiting = {}

    local function say(messages)
      for _, message in ipairs(messages or {}) do publish(message) end
    end

    local function answer(firing, given)
      if given.fail then return publish(firings.failed(firing, given.fail)) end
      publish(firings.answered(firing, outputs_of(definition, given)))
    end

    local function open(firing)
      local node = {
        id = ("%s/%s/%s"):format(firing.context.session_id, firing.run_id, firing.node_id),
        run_id = firing.run_id, node_id = firing.node_id,
        config = firing.params, context = firing.context, services = services, state = {},
      }
      waiting[node] = {}
      say(definition.open(node))
      return node
    end

    local function arrives(node, firing)
      local given = definition.input[firing.input.constructor](node, firing.input.value) or {}
      if not given.ask then return answer(firing, given) end
      table.insert(waiting[node], firing)
      say(given.ask)
    end

    local receive = firings.receiver(module.kinds, {
      open = open,
      fire = arrives,
      interrupt = function(node) say(definition.cancel(node)) end,
      retire = function(node)
        waiting[node] = nil
        say(definition.close(node))
      end,
    })

    return function(body)
      receive(body)
      local hears = definition.hears[body.kind]
      if not hears then return end
      for node, asked in pairs(waiting) do
        local given = hears(node, body)
        if given then answer(table.remove(asked, 1), given) end
      end
    end
  end

  return module
end
