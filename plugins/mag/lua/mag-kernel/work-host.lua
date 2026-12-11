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
--
-- run (plain functions, no self):
--   open(record) -> true | nil, err      fire(id, activation) -> bool
--   kill(id)                             dropped(token, reason)
--   steer(id, message) -> bool           interrupt(failure) -> settled
--   bus_observation(observation) -> bool
--   bus_response(response) -> claimed, admissions
--   bus_deferred_reply(reply) -> claimed, admissions
--   record_prepared_write(id, output) -> event?
--   event(from, body) -> bool            pump()
--   image_bindings() -> table
--   consumed_outputs({ { id, wire } })

local WorkRun = require("work-run")

local registry = require("shipped-registry")

-- `name` is the kernel identity `mag.hello` advertises.
local M = { name = "mag-kernel", registry = registry }

function M.new_run(meta, callbacks)
  local work_run = WorkRun.new({
    run_id = meta.run_id, scope = meta.scope, session_id = meta.session_id,
    principal = meta.principal, model_snapshot = meta.model_snapshot,
    conversation_id = meta.conversation_id,
    registry = registry, log = WorkRun.logger(meta.scope),
  }, {
    done = callbacks.done,
    observe = callbacks.event,
    bus = callbacks.bus,
  })
  local host = work_run.host

  local run = {}
  function run.open(record) return work_run.open(record) end
  function run.fire(id, activation) return work_run.fire(id, activation) end
  function run.kill(id) work_run.kill(id) end
  function run.dropped(token, reason) host:dropped(token, reason) end
  function run.steer(id, message) return host:signal(id, "steer", message) end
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
  function run.record_prepared_write(id, output) return host:record_prepared_write(id, output) end
  function run.event(from, body) return work_run.compaction.event(from, body) == true end
  function run.pump() work_run.compaction.pump() end
  function run.image_bindings() return host.image_bindings end
  function run.consumed_outputs(outputs) work_run.consumed_outputs(outputs) end
  return run
end

return M
