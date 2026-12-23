-- The MAG process speaks JSON lines. This actor reads the bus for it and
-- publishes what it says. Each line to MAG is one bus message and its sender,
-- `{ from, body }`; each line from MAG is the body of one message, published
-- here as sent by MAG. For model turns and inboxes only receipts travel on the log;
-- mag-relay holds the fire and done bodies.
--
--   actor -> live log -> MAG actor -> process
--   actor <- live log <- MAG actor <- process
local event = require("core.event")
local envelope = require("core.envelope")
local graph = require("nefor.graph_protocol")
local json_lines_plugin = require("libs.json-lines-plugin")
local private = require("libs.compositors.private-tool-replies")
local provider = require("nefor.provider_protocol")
local replay = require("libs.sessions.replay")

local requests = {
  [graph.load.kind] = true, [graph.build.kind] = true,
  [graph.execute.kind] = true, [graph.apply.kind] = true,
  [graph.host_input.kind] = true, [graph.deferred_reply.kind] = true,
  [graph.kill_run.kind] = true, [graph.kill_all_runs.kind] = true,
  [graph.interrupt_run.kind] = true, [graph.resume_actor.kind] = true,
  ["mag.ping"] = true, ["mag.signal_node"] = true,
  ["graph.node.done"] = true,
}

-- Work still running inside the process needs the answers from its actors.
local replies = {
  [private.marker] = true,
  ["tool.result"] = true, ["tool.stream"] = true, ["tool.file_allowed"] = true,
  [provider.context_included.kind] = true, [provider.event.kind] = true,
  ["conversation.fact.recorded"] = true, ["conversation.fact.rejected"] = true,
  ["conversation.context.snapshot"] = true, ["conversation.query.rejected"] = true,
  ["conversation.context.notice.accepted"] = true, ["conversation.context.notice.rejected"] = true,
  ["conversation.context.compact.accepted"] = true, ["conversation.context.compact.rejected"] = true,
  ["conversation.context.compact.cancelled"] = true, ["conversation.compaction.prepared"] = true,
}

return function(command, opts)
  local name = "mag"
  local relay = require("nodes.private_firings")(name, opts.settlement_ingress)
  local plugin

  local function wanted(env)
    local body = env.body
    return requests[body.kind] or replies[body.kind] or body.file_approval_id
  end

  -- A private read has no public tool.result. Index the exact reply the
  -- process accepted (including its framing fallback), not the marker.
  local readers = {}
  local function listen(receiver)
    readers[#readers + 1] = receiver
  end
  local forward = private.mag_egress {
    transport = opts.private_tool_transport,
    ordinary = function(envs)
      for _, env in ipairs(envs) do
        local ok, err = plugin.send { from = env.from, body = env.body }
        if not ok then return nil, err end
      end
      return true
    end,
    deliver = function(target, wire)
      local ok, err = nefor.engine.deliver(target, wire)
      if not ok then return nil, err end
      local reply = nefor.json.decode(wire).body
      for _, receive in ipairs(readers) do receive(reply) end
      return true
    end,
  }

  local function send(env)
    local ok, err = forward({ env })
    -- A process that is gone is reported by its exit.
    if err and err.code ~= "unavailable" and err.code ~= "writer_closed" then
      nefor.log.warn("MAG delivery refused", {
        kind = env.body.kind, id = env.body.id, code = err.code, error = err.message,
      })
    end
    return ok, err
  end

  -- Every live row another actor publishes, including those before MAG is
  -- ready: the process reads them in order once it starts reading.
  local function receive(entry)
    if entry.origin ~= "step" or entry.historical
        or (entry.target ~= nil and entry.target ~= name) then return end
    local ev = event.decode(entry)
    if not ev or ev.decoded.type ~= "event" or ev.decoded.from == name then return end
    -- A row without a sender comes from the engine.
    local env = { type = "event", from = ev.decoded.from or "engine", ts = ev.decoded.ts, body = ev.body }
    if env.body.kind == private.marker then
      if not replay.original_broadcast_step(entry) then return end
      env.private_tool_marker_payload = entry.payload
    end
    local input = relay.to_plugin(env)
    if input and wanted(input) then return send(input) end
  end

  plugin = json_lines_plugin.new {
    name = name, command = command,
    -- MAG announces itself with `mag.hello`, which carries its registry.
    on_ready = function() end,
    on_line = function(body)
      if not relay.from_plugin { from = name, body = body } then envelope.emit_as(name, nil, body) end
    end,
    receive_msg = receive,
  }
  plugin.stock_node_actor = relay.stock_node_actor
  plugin.listen_private = listen
  -- A message for MAG alone, not published on the bus.
  plugin.deliver = function(body) return send { from = "nefor-agent", body = body } end
  return plugin
end
