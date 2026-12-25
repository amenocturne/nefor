-- The `mag` process, which compiles and runs the graphs, and its place on the bus.
--
-- It speaks JSON lines. This actor reads the bus for it, one `{ from, body }` line for
-- every message it has a use for, and publishes the lines it writes, as sent by `mag`:
--
--   bus ──> this actor ──> mag process ──> this actor ──> bus
--
-- It also gives every node module (nodes/init.lua) its actor, because the two share some
-- of what doesn't go over the bus (actors.lua): the firings of models and inboxes with
-- their answers, and the files that were read.
local envelope = require("core.envelope")
local event = require("core.event")
local json_decode = require("core.json_decode")
local conversation = require("nefor.conversation_protocol")
local graph = require("nefor.graph_protocol")
local json_lines_plugin = require("libs.json-lines-plugin")
local private_firings = require("nodes.private_firings")
local tool_outputs = require("nodes.tool_outputs")
local tool = require("nefor.tool_protocol")

local NAME = "mag"

local READ_BY_MAG = {
  -- What others ask of it.
  [graph.load.kind] = true, [graph.build.kind] = true, [graph.execute.kind] = true,
  [graph.host_input.kind] = true, [graph.deferred_reply.kind] = true,
  [graph.kill_run.kind] = true, [graph.interrupt_run.kind] = true,
  ["mag.ping"] = true, ["mag.signal_node"] = true,
  -- What the nodes answer.
  ["graph.node.done"] = true,
  -- What the tools reply to the nodes that run them.
  [tool.result.kind] = true, ["tool.file_allowed"] = true,
}

-- What a node asks of it, besides answering: to pass a tool call to the gate or to end one,
-- and about the type of an answer.
local ASKED_OF_MAG = { [tool.invoke.kind] = true, [tool.cancel.kind] = true, [tool.kill.kind] = true,
  ["mag.schema"] = true }

-- `settlements` takes the results of tools on their way into a conversation, and
-- `file_replies` holds the files that were read until this actor takes them.
return function(command, settlements, file_replies)
  local bodies = private_firings.new()
  local nodes = {}    -- what the node modules do with a message, …
  local remember = {} -- … and those that also learn from the messages of a saved session
  local outputs = tool_outputs.new()
  local mag

  -- What was read from a file, in exchange for its receipt.
  local function send_file(from, receipt)
    local reply = file_replies.take(receipt)
    if not reply then return end
    mag.send { from = from, body = reply }
    -- The model that asked for the file has to see it too (turn/tool_replies.lua).
    for _, receive in ipairs(nodes) do receive(reply) end
  end

  local function to_process(entry)
    if entry.origin ~= "step" or (entry.target ~= nil and entry.target ~= NAME) then return end
    local message = event.decode(entry)
    if not message or message.decoded.type ~= "event" or message.decoded.from == NAME then return end
    local from, body = message.decoded.from, message.body
    if body.kind == tool.pending_result_kind then
      send_file(from, body)
    elseif body.kind == private_firings.done then
      local request = bodies.take(body)
      if request then mag.send { from = from, body = request } end
    elseif READ_BY_MAG[body.kind] or body.file_approval_id then
      mag.send { from = from, body = body }
    end
  end

  local function from_process(body)
    outputs.complete(body)
    if private_firings.keeps(body.kind) then return bodies.leave(NAME, private_firings.firing, body) end
    if settlements.publish { from = NAME, body = body } then return end
    envelope.emit_as(NAME, nil, body)
  end

  mag = json_lines_plugin.new {
    name = NAME, command = command,
    on_ready = function() end, -- it announces itself with `mag.hello`
    on_line = from_process,
    receive_msg = to_process,
  }

  mag.tool_outputs = outputs

  -- To read a long session takes a while, so it happens once for all node modules.
  function mag.read_old(rows)
    for _, entry in ipairs(rows) do
      local message = entry.origin == "step" and json_decode.shared(entry.payload)
      if message and message.type == "event" then
        for _, learn in ipairs(remember) do learn(message.body) end
      end
    end
  end

  -- The actor of a node module.
  function mag.node(module, ...)
    local function publish(body)
      if ASKED_OF_MAG[body.kind] or (body.kind == "graph.node.done" and private_firings.keeps(next(module.kinds))) then
        return bodies.leave(module.name, private_firings.done, body)
      end
      if body.kind == conversation.fact_append.kind and settlements.publish { from = NAME, body = body } then return end
      envelope.emit_as(module.name, nil, body)
    end
    local receive, learn = module.new(publish, ...)
    nodes[#nodes + 1], remember[#remember + 1] = receive, learn
    return { name = module.name, receive_msg = function(entry)
      if (entry.target and entry.target ~= module.name) then return end
      local message = event.decode(entry)
      if not message or message.decoded.type ~= "event" then return end
      local body = message.body
      if body.kind == private_firings.firing then body = bodies.take(body, module.kinds) end
      if body then receive(body) end
    end }
  end

  -- Tell the process something that isn't for the bus.
  function mag.deliver(body) mag.send { from = "nefor-agent", body = body } end

  return mag
end
