-- plugins/mag/lua/mag-kernel/work-host.lua — the work host the Rust graph
-- runtime drives.
--
-- The Rust runtime owns routing, topology, the inventory and operations; this
-- entry loads only what runs node work: the factory registry and one
-- work-run.lua per run (hosts, compaction broker, feedback bank, capability
-- provenance, persistence). init.lua is the other entry over the same
-- work.lua and work-run.lua, for the Lua graph runtime.
--
-- Nothing here reads run state. What the runtime knows about the graph comes
-- in as arguments: the node's record at open, the stock feedback destination
-- at claim_arrival, the consumed outputs after each modification. What the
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
--   arrival_routed(token)
--   claim_arrival(sender, wire, output, arrival, ordinal, destination) -> token?
--   steer(id, message) -> bool           interrupt(failure) -> settled
--   bus_observation(observation) -> bool
--   bus_response(response) -> claimed, admissions
--   bus_deferred_reply(reply) -> claimed, admissions
--   record_prepared_write(id, output) -> event?
--   event(from, body) -> bool            pump()
--   pump_feedback() -> bool              flush_feedback()
--   image_bindings() -> table
--   consumed_outputs({ { id, wire } })   close()
--
-- session_boundary(from, body) -> bool: a sessions boundary, for every run.

local WorkRun = require("work-run")

local ok_persist, persistence = pcall(require, "output-persistence")
if not ok_persist then persistence = nil end

local registry = require("shipped-registry")

-- Live runs, for session boundaries that revoke every run's feedback cohorts.
local runs = {}

-- `name` is the kernel identity `mag.hello` advertises, the same for either
-- graph runtime.
local M = { name = "mag-kernel", registry = registry }

function M.new_run(meta, callbacks)
  local sessions_root = nefor.fs and nefor.fs.sessions_root and nefor.fs.sessions_root()
  -- Deferred tool feedback lands in the session layout init.lua persists
  -- outputs in (sessions/<id>/mag/runs/<run>/@arrival-<ordinal>.output).
  local function capture(node_id, output, ordinal)
    if not persistence then return end
    return persistence.capture(sessions_root, {
      run_id = meta.run_id, run_name = meta.run_id,
      session_id = meta.session_id, node_id = node_id,
    }, output, ordinal)
  end
  local function persist_captured(captured, _, atomic)
    if not captured then return end
    local persisted, reason = persistence.persist_captured(captured, atomic)
    if type(persisted) ~= "table" or type(persisted.output_path) ~= "string" then return nil, reason end
    return persisted
  end

  local work_run = WorkRun.new({
    run_id = meta.run_id, scope = meta.scope, session_id = meta.session_id,
    principal = meta.principal, model_snapshot = meta.model_snapshot,
    conversation_id = meta.conversation_id,
    registry = registry, log = WorkRun.logger(meta.scope),
  }, {
    done = callbacks.done,
    observe = callbacks.event,
    bus = callbacks.bus,
    capture = capture,
    persist_captured = persist_captured,
  })
  runs[work_run] = work_run
  local host = work_run.host

  local run = {}
  function run.open(record) return work_run.open(record) end
  function run.fire(id, activation) return work_run.fire(id, activation) end
  function run.kill(id) work_run.kill(id) end
  function run.dropped(token, reason) host:dropped(token, reason) end
  function run.arrival_routed(token) host:arrival_routed(token) end
  function run.claim_arrival(sender, wire, output, arrival, ordinal, destination)
    local token = work_run.claim_arrival(sender, wire, output, arrival, ordinal, destination)
    return token and token.id or nil
  end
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
  function run.pump_feedback() return work_run.pump_feedback() end
  function run.flush_feedback() work_run.flush_feedback() end
  function run.image_bindings() return host.image_bindings end
  function run.consumed_outputs(outputs) work_run.consumed_outputs(outputs) end
  function run.close()
    work_run.close()
    runs[work_run] = nil
  end
  return run
end

function M.session_boundary(from, body)
  return WorkRun.session_boundary(from, body, runs)
end

return M
