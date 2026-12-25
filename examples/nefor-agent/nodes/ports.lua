-- Makes an actor out of what a file says of its node. The node's input is an enum and each
-- of its outputs has a wire, and MAG names both as the ports of the node. The file gives:
--
--   name             of the node. Its firings are `graph.node.<name>`, and its actor `mag-<name>`
--   outputs          the names of its outputs. The wire of an output X is `nefor.<name>.X`
--   open(node, memory)          a graph has the node now
--   input.X(node, value)        a value has arrived at the port X
--   hears[kind](node, message)  a message of the bus. Every node of this type hears it
--   cancel(node)     optional: a person stops what the run does now. What the node was asked it
--                    still answers
--   close(node)      the graph is gone, and nobody waits for an answer any more
--   remembers[kind](memory, message)
--                    optional: what a node has to know of the time before it opens. It is a
--                    message of the bus, also one of a saved session: the lead's graph starts
--                    again with every nefor, and its nodes go on where they were. `memory` is a
--                    table of the file, and `open` gets it. Everybody reads the same message, so what is
--                    kept of it is a copy
--
-- `node` has the `config` that the author of the graph wrote, the `context` of the run, an
-- `id`, `run_id` and `node_id`, the `services` of this config (nodes/init.lua), and a `state`
-- that nobody else reads. `node.id_of(node_id)` is the `id` of another node of the graph, and
-- `node.is_stopped(turn)` says whether a person has stopped this turn of an agent (nudges.lua).
--
-- `open`, `cancel` and `close` return messages for the bus, or nothing. An input returns one
-- of these, and so does what is heard, once the node waits for an answer:
--
--   nothing              the graph has nothing to do because of this
--   { Out = value, … }   what the node gives, by the names of its outputs. With `say`, a list of
--                        messages, it says these on the bus first, also when it gives nothing
--   { ask = messages }   it asks on the bus, and gives something once it hears the answer
--   { fail = reason }    the graph or the config is wrong. The run fails and says why
local conversation = require("nefor.conversation_protocol")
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
    local nodes = firings.new(publish)
    -- By their ids. A node begins with its first firing, and the turn can be stopped before that.
    local stopped_turns = {}
    local memory, has_opened = {}, false

    local function remember(message)
      local learn = definition.remembers and definition.remembers[message.kind]
      if learn and not has_opened then learn(memory, message) end
    end

    local function say(messages)
      for _, message in ipairs(messages or {}) do publish(message) end
    end

    local function id_of(firing, node_id)
      return ("%s/%s/%s"):format(firing.context.session_id, firing.run_id, node_id)
    end

    local function answer(firing, given)
      if given.fail then return nodes.fail(firing, given.fail) end
      say(given.say)
      nodes.answer(firing, outputs_of(definition, given))
    end

    local receive = nodes.receiver(module.kinds, {
      open = function(firing)
        local node = {
          id = id_of(firing, firing.node_id),
          id_of = function(node_id) return id_of(firing, node_id) end,
          is_stopped = function(turn) return stopped_turns[turn] == true end,
          run_id = firing.run_id, node_id = firing.node_id,
          config = firing.params, context = firing.context, services = services, state = {},
          waiting = {}, -- the firings that get their answer once it hears something
        }
        has_opened = true
        say(definition.open(node, memory))
        return node
      end,

      fire = function(node, firing)
        local given = definition.input[firing.input.constructor](node, firing.input.value) or {}
        if not given.ask then return answer(firing, given) end
        table.insert(node.waiting, firing)
        say(given.ask)
      end,

      hear = function(node, message)
        local given = definition.hears[message.kind](node, message)
        if not given then return end
        if given.ask then return say(given.ask) end
        answer(table.remove(node.waiting, 1), given)
      end,
      heard = definition.hears,

      interrupt = definition.cancel and function(node) say(definition.cancel(node)) end,
      retire = function(node) say(definition.close(node)) end,
    })

    return function(message)
      if message.kind == conversation.turn_stopped.kind then stopped_turns[message.turn] = true end
      remember(message)
      return receive(message)
    end, remember
  end

  return module
end
