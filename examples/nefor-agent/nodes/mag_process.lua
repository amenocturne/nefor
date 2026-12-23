-- The `mag` process, which compiles and runs the graphs, and its place on the bus.
--
-- It speaks JSON lines. This actor reads the bus for it, one `{ from, body }` line for
-- every message it has a use for, and publishes the lines it writes, as sent by `mag`:
--
--   bus ──> this actor ──> mag process ──> this actor ──> bus
--
-- It also gives every node module (nodes/init.lua) its actor, because the two share
-- what doesn't go over the bus:
--
--   * the firings of models and inboxes, and their answers (private_firings.lua)
--   * a file a tool has read. MAG gets the text for the model of this round; the bus
--     gets a marker, and the session what the model could see of it
local envelope = require("core.envelope")
local event = require("core.event")
local conversation = require("nefor.conversation_protocol")
local graph = require("nefor.graph_protocol")
local json_lines_plugin = require("libs.json-lines-plugin")
local private_firings = require("nodes.private_firings")
local private_replies = require("libs.compositors.private-tool-replies")
local provider = require("nefor.provider_protocol")
local tool = require("nefor.tool_protocol")

local NAME = "mag"

local READ_BY_MAG = {}
local function read_by_mag(...)
  for _, kind in ipairs({ ... }) do READ_BY_MAG[kind] = true end
end
-- What others ask of it, and what the nodes answer.
read_by_mag(graph.load.kind, graph.build.kind, graph.execute.kind, graph.apply.kind, graph.host_input.kind,
  graph.deferred_reply.kind, graph.kill_run.kind, graph.kill_all_runs.kind, graph.interrupt_run.kind,
  graph.resume_actor.kind, "mag.ping", "mag.signal_node", "graph.node.done")
-- What the tools reply to the nodes that run them.
read_by_mag(tool.pending_result_kind, tool.result.kind, tool.stream.kind, "tool.file_allowed")
-- Agents that answer with a value of a type, not with text, run inside the process. They
-- are the other half of nodes/model: these are what their requests come back with.
read_by_mag(provider.context_included.kind, provider.event.kind, conversation.fact_recorded.kind,
  conversation.fact_rejected.kind, conversation.context_snapshot.kind, conversation.query_rejected.kind,
  conversation.context_notice_accepted.kind, conversation.context_notice_rejected.kind,
  conversation.context_compact_accepted.kind, conversation.context_compact_rejected.kind,
  conversation.context_compact_cancelled.kind, conversation.compaction_prepared.kind)

-- `settlements` takes the results of tools on their way into a conversation, and
-- `file_replies` holds the files that were read (runtime/private-results.lua).
return function(command, settlements, file_replies)
  local bodies = private_firings.new()
  local nodes = {} -- what the node modules do with a message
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
    deliver = function(target, line)
      local sent, err = nefor.engine.deliver(target, line)
      if not sent then return nil, err end
      -- The model that asked for the file has to see it too (model/tool_replies.lua).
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

  -- What another actor says, also before the process is ready: it reads from the start.
  local function to_process(entry)
    if entry.origin ~= "step" or entry.historical or (entry.target ~= nil and entry.target ~= NAME) then return end
    local message = event.decode(entry)
    if not message or message.decoded.type ~= "event" or message.decoded.from == NAME then return end
    local body = message.body
    if body.kind == private_firings.done then body = bodies.take(body) end
    if not body or not (READ_BY_MAG[body.kind] or body.file_approval_id) then return end
    -- The marker of a file is compared with the row it came in.
    local marker = body.kind == tool.pending_result_kind and entry.payload or nil
    -- The engine's own messages have no sender.
    send { from = message.decoded.from or "engine", body = body, private_tool_marker_payload = marker }
  end

  local function from_process(body)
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

  -- The actor of a node module.
  function mag.node(module, deps)
    local function publish(body)
      if body.kind == "graph.node.done" and bodies.keeps(next(module.kinds)) then
        return bodies.leave(module.name, private_firings.done, body)
      end
      if body.kind == conversation.fact_append.kind and settlements.publish { from = NAME, body = body } then return end
      envelope.emit_as(module.name, nil, body)
    end
    local receive = module.new(publish, deps)
    nodes[#nodes + 1] = receive
    return { name = module.name, receive_msg = function(entry)
      if entry.historical or (entry.target and entry.target ~= module.name) then return end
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
