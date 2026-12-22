-- plugins/mag/lua/mag-kernel/work-host.lua — the work host the Rust graph
-- runtime drives.
--
-- The Rust runtime owns routing, topology, the inventory and operations; this
-- entry loads only what runs node work: the factory registry and one
-- work-run.lua per run (hosts, compaction broker, capability provenance).
--
-- Nothing here reads run state. What the runtime knows about the graph comes
-- in as arguments: the node's record at open, the consumed outputs after each
-- modification. What the
-- host decides goes back as data: `done` answers through the run's callback,
-- admissions from the bus_* calls, tokens as integers.
--
-- new_run(meta, callbacks) -> run
--   meta:      run_id, scope, session_id?, principal?, conversation_id?,
--              model_snapshot?
--   callbacks: done(id, done)   a node's outputs and status
--              event(event)     an observation event, not yet run-stamped
--              bus(envelope)    a run-stamped envelope for the bus
--              next_collection_seq()  the run's next DynamicList collection number
--
-- run (plain functions, no self):
--   open(record) -> true | nil, err      fire(id, activation) -> bool
--   kill(id)                             dropped(token, reason)
--   interrupt(failure) -> settled
--   bus_observation(observation) -> bool
--   bus_response(response) -> claimed, admissions
--   bus_deferred_reply(reply) -> claimed, admissions
--   event(from, body) -> bool            pump()
--   image_bindings() -> table
--   with_replies(result) -> result, its tool handles holding their replies
--   consumed_outputs({ { id, wire } })

local WorkRun = require("work-run")

local registry = require("shipped-registry")

-- `name` is the kernel identity `mag.hello` advertises.
local M = { name = "mag-kernel", registry = registry }

function M.new_run(meta, callbacks)
  local models = {}
  local work_run = WorkRun.new({
    run_id = meta.run_id, scope = meta.scope, session_id = meta.session_id,
    principal = meta.principal, model_snapshot = meta.model_snapshot,
    conversation_id = meta.conversation_id,
    registry = registry, log = WorkRun.logger(meta.scope),
  }, {
    model_active = function(id) return models[id] ~= nil end,
    done = callbacks.done,
    observe = callbacks.event,
    bus = callbacks.bus,
    next_collection_seq = callbacks.next_collection_seq,
  })
  local host = work_run.host

  local run = {}
  function run.open(record) return work_run.open(record) end
  function run.fire(id, activation) return work_run.fire(id, activation) end
  function run.kill(id) work_run.kill(id) end
  function run.model_retire(id) models[id] = nil end

  function run.model_fire(id, firing, kind, turn_id, reason)
    local node = models[id] or { pending = {} }
    models[id] = node
    if kind == "Right" then
      turn_id = node.batch and node.batch.turn_id
      node.batch = nil
    end
    node.pending[firing] = { kind = kind, turn_id = turn_id, reason = reason,
      batch = reason and node.batch }
  end

  -- A model's group is a round-trip reference, never a capability selector.
  -- Only the host's own group reaches the requests run-tool opens.
  function run.external_reply(id, firing, wire, kind, metadata)
    local node = models[id]
    local fire = node and node.pending[firing]
    if fire then node.pending[firing] = nil end
    if not metadata then return end
    if not fire or wire ~= "nefor.llm.TurnOutput" or type(metadata.cancel_group) ~= "string"
        or metadata.cancel_group == "" then
      return nil, "unexpected external output metadata"
    end
    if kind == "ToolCalls" then
      local context = metadata.tool_batch_context
      if not (fire.kind == "Begin" or fire.kind == "Left" or fire.kind == "Messages" or fire.kind == "Projected"
          or fire.kind == "Followup" or fire.kind == "Right") or node.batch
          or type(context) ~= "table" or type(context.turn_id) ~= "string"
          or (fire.turn_id and fire.turn_id ~= context.turn_id)
          or type(metadata.tool_result_refs) ~= "table" or metadata.interruption ~= nil then
        return nil, "invalid model tool batch"
      end
      node.batch = { ref = metadata.cancel_group, group = nefor.opaque_id(), turn_id = context.turn_id }
      return node.batch.group
    end
    -- Feedback can already be in flight when the acknowledgement arrives.
    local batch = fire.batch or node.batch
    if kind ~= "ControlAck" or not batch or not fire.reason
        or not (fire.kind == "Cancel" or (fire.kind == "StopTurn" and fire.turn_id == batch.turn_id))
        or metadata.cancel_group ~= batch.ref or metadata.interruption ~= fire.reason then
      return nil, "model interruption does not match the control firing and outstanding batch"
    end
    for key in pairs(metadata) do
      if key ~= "cancel_group" and key ~= "interruption" then return nil, "unexpected control metadata" end
    end
    if batch == node.batch then
      node.batch = nil
      host:cancel_capabilities(id, { group = batch.group, reason = fire.reason })
    end
  end
  function run.dropped(token, reason) host:dropped(token, reason) end
  function run.interrupt(failure)
    work_run.compaction.interrupt(failure)
    return host:interrupt(failure)
  end
  function run.bus_observation(observation) return host:bus_observation(observation) end
  function run.bus_response(response)
    return host:bus_response(response), host:take_admissions()
  end
  function run.bus_deferred_reply(reply)
    return host:bus_deferred_reply(reply), host:take_admissions()
  end
  function run.event(from, body) return work_run.compaction.event(from, body) == true end
  function run.pump() work_run.compaction.pump() end
  function run.image_bindings() return host.image_bindings end
  run.with_replies = work_run.with_replies
  function run.consumed_outputs(outputs) work_run.consumed_outputs(outputs) end
  return run
end

return M
