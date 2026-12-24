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
local conversation = require("nefor.conversation_protocol")
local graph = require("nefor.graph_protocol")
local json_lines_plugin = require("libs.json-lines-plugin")
local private_firings = require("nodes.private_firings")
local private_replies = require("libs.compositors.private-tool-replies")
local tool_outputs = require("nodes.tool_outputs")
local tool = require("nefor.tool_protocol")

local NAME = "mag"

local READ_BY_MAG = {
  -- What others ask of it.
  [graph.load.kind] = true, [graph.build.kind] = true, [graph.execute.kind] = true,
  [graph.apply.kind] = true, [graph.host_input.kind] = true, [graph.deferred_reply.kind] = true,
  [graph.kill_run.kind] = true, [graph.kill_all_runs.kind] = true, [graph.interrupt_run.kind] = true,
  [graph.resume_actor.kind] = true, ["mag.ping"] = true, ["mag.signal_node"] = true,
  -- What the nodes answer.
  ["graph.node.done"] = true,
  -- What the tools reply to the nodes that run them.
  [tool.pending_result_kind] = true, [tool.result.kind] = true, ["tool.file_allowed"] = true,
}

-- What a node asks of it, besides answering: to pass a tool call to the gate or cancel it,
-- and about the type of an answer.
local ASKED_OF_MAG = { [tool.invoke.kind] = true, [tool.cancel.kind] = true, ["mag.schema"] = true }

-- `settlements` takes the results of tools on their way into a conversation, and
-- `file_replies` holds the files that were read until this actor takes them.
return function(command, settlements, file_replies)
  local bodies = private_firings.new()
  local nodes = {} -- what the node modules do with a message
  local outputs = tool_outputs.new()
  local mag

  local forward = private_replies.mag_egress {
    transport = file_replies,
    ordinary = function(messages)
      for _, message in ipairs(messages) do
        local sent, err = mag.send { from = message.from, body = message.body }
        if not sent then return nil, err end
      end
      return true
    end,
    deliver = function(_, line)
      local sent, err = mag.child:write(line)
      if not sent then return nil, err end
      -- The model that asked for the file has to see it too (turn/tool_replies.lua).
      local reply = nefor.json.decode(line).body
      for _, receive in ipairs(nodes) do receive(reply) end
      return true
    end,
  }

  local function send(message)
    local sent, err = forward({ message })
    -- When the process is gone, its exit is reported on its own.
    if err and err.code ~= "unavailable" and err.code ~= "writer_closed" then
      nefor.log.warn("MAG delivery refused", {
        kind = message.body.kind, id = message.body.id, code = err.code, error = err.message,
      })
    end
    return sent, err
  end

  local function to_process(entry)
    if entry.origin ~= "step" or (entry.target ~= nil and entry.target ~= NAME) then return end
    local message = event.decode(entry)
    if not message or message.decoded.type ~= "event" or message.decoded.from == NAME then return end
    local body = message.body
    if body.kind == private_firings.done then
      local request = bodies.take(body)
      if request then send { from = message.decoded.from, body = request } end
      return
    end
    if not body or not (READ_BY_MAG[body.kind] or body.file_approval_id) then return end
    -- The marker of a file is compared with the row it came in.
    local marker = body.kind == tool.pending_result_kind and entry.payload or nil
    send { from = message.decoded.from, body = body, private_tool_marker_payload = marker }
  end

  local function from_process(body)
    outputs.complete(body)
    if bodies.keeps(body.kind) then return bodies.leave(NAME, private_firings.firing, body) end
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

  -- The actor of a node module.
  function mag.node(module, ...)
    local function publish(body)
      if ASKED_OF_MAG[body.kind] or (body.kind == "graph.node.done" and bodies.keeps(next(module.kinds))) then
        return bodies.leave(module.name, private_firings.done, body)
      end
      if body.kind == conversation.fact_append.kind and settlements.publish { from = NAME, body = body } then return end
      envelope.emit_as(module.name, nil, body)
    end
    local receive = module.new(publish, ...)
    nodes[#nodes + 1] = receive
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
  function mag.deliver(body) return send { from = "nefor-agent", body = body } end

  return mag
end
