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
local saved
local listen = require("core.listen")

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
  if M.installed then listen(spec.receive_msg, spec.read_old, saved) end
end

function M.install(rows)
  if M.installed then return end
  saved = rows
  for _, spec in ipairs(M.actors) do listen(spec.receive_msg, spec.read_old, saved) end
  M.installed = true
end

-- Test-only: clear all registered actors and reset draining state.
-- Production code should not call this.
function M._reset()
  saved = nil
  M.actors = {}
  M.installed = false
end

return M
