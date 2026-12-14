-- The MAG process speaks NCP, not the bus protocol. Its actor publishes
-- lifecycle events and each node's declared send kind as ordinary rows.
-- Node actors answer with graph.node.done; the runtime matches firings.
--
--   actor -> live log -> MAG actor -> process
--   actor <- live log <- MAG actor <- process
local actor = require("core.actor")
local graph = require("nefor.graph_protocol")
local private = require("libs.compositors.private-tool-replies")
local provider = require("nefor.provider_protocol")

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
  local mag = actor.identity_spec("mag", command)
  local publish = mag.from_plugin
  mag.from_plugin = function(envs)
    for _, env in ipairs(envs) do
      -- Large tool settlements travel privately to the conversation reader.
      if not opts.settlement_ingress.publish(env) then publish({ env }) end
    end
  end

  local forward = private.mag_egress {
    transport = opts.private_tool_transport, error_kind = nefor.engine.error_kind,
    ordinary = mag.to_plugin,
    deliver = function(...) return nefor.engine.deliver(...) end,
  }
  -- NCP gives a late-starting process the live prefix at ready, then the
  -- tail. Keep both on one cursor, including private replies at their markers.
  local through = 0
  mag.to_plugin = function(envs, positions)
    local inputs = {}
    for i, env in ipairs(envs) do
      local body = env.body
      if positions[i] > through and (body.kind == "graph.node.done" or env.from ~= mag.name)
          and (env.entry_target == nil or env.entry_target == mag.name)
          and (requests[body.kind] or replies[body.kind] or body.file_approval_id
            or (body.caller == mag.name and (body.kind == "action.result" or body.kind == "action.stream"))) then
        inputs[#inputs + 1] = env
      end
      through = math.max(through, positions[i])
    end
    if #inputs > 0 then forward(inputs) end
  end
  return mag
end
