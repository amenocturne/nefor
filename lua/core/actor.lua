-- Register Lua actors and subprocess adapters so both can participate in the composition’s
-- dispatch.

local M = {
  actors = {},

  installed = false,
}

-- Register an actor. Two shapes:
--
--   * Pure-Lua actor — no `command` field. Lives entirely in this VM;
--     receive_msg sees every wire envelope, send_msg emits via
--     nefor.engine.send.
--
--   * Process owner — the actor reads stdout one line at a time and writes
--     through its own `child` handle. It decides what reaches the bus.
local subscribe

function M.spawn(spec)
  if type(spec) ~= "table" then
    error("actor.spawn: spec must be a table", 2)
  end
  if type(spec.name) ~= "string" or spec.name == "" then
    error("actor.spawn: spec.name must be a non-empty string", 2)
  end
  if type(spec.receive_msg) ~= "function" then
    error("actor.spawn: spec.receive_msg must be a function", 2)
  end
  if spec.read_imported ~= nil and type(spec.read_imported) ~= "boolean" then
    error("actor.spawn: spec.read_imported must be a boolean or nil", 2)
  end

  if spec.command then
    if type(spec.on_stdout) ~= "function" then
      error("actor.spawn: spec.command needs spec.on_stdout to read the process's output", 2)
    end
    spec.child = assert(nefor.spawn {
      command = spec.command,
      on_stdout = spec.on_stdout,
      on_stderr = spec.on_stderr,
      on_exit = spec.on_exit,
    })
  end

  -- Only attach after native registration has accepted a command actor.
  M.actors[#M.actors + 1] = spec
  if M.installed then subscribe(spec) end
end

subscribe = function(spec)
  if spec.read_fold_index then
    nefor.bus.on_fold(spec.receive_msg, true)
  elseif spec.read_imported then
    nefor.bus.on_fold(spec.receive_msg)
  elseif spec.read_all_entries then
    nefor.bus.on_entry(spec.receive_msg)
  elseif nefor.bus and nefor.bus.on_event then
    nefor.bus.on_event("*", spec.receive_msg)
  end
end

function M.install()
  if M.installed then return end
  for _, spec in ipairs(M.actors) do subscribe(spec) end

  M.installed = true
end

-- Test-only: clear all registered actors and reset draining state.
-- Production code should not call this.
function M._reset()
  M.actors = {}
  M.installed = false
end

return M
