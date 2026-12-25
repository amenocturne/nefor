-- Register Lua actors and subprocess adapters so both can participate in the composition’s
-- dispatch.

local event = require("core.event")
local listen = require("core.listen")
local unanswered = require("nefor.unanswered")

-- A process has one bus, so there is one list of who listens on it.
-- ast-grep-ignore: changing-file-variable
local M = {
  actors = {},
  installed = false,
  saved = nil, -- the rows of the session that is resumed, known at the install
}

local function message_of(entry)
  local message = event.decode(entry)
  if message then return message.body, message.decoded.from end
end

local function start_listening(spec, saved)
  listen(unanswered.guard(spec.name, message_of, spec.receive_msg), spec.read_old, saved)
end

-- Register an actor. Three shapes:
--
--   * Pure-Lua actor — no `command` field. Lives entirely in this VM;
--     receive_msg sees every wire envelope, send_msg emits via
--     nefor.engine.send.
--
--   * Process owner — the actor reads stdout one line at a time and writes
--     through its own `child` handle. It decides what reaches the bus.
--
--   * Client of a plugin that runs its process itself — `connect` starts it and
--     returns the client, which has `close` like any other child.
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

  if spec.connect then spec.child = assert(spec.connect()) end

  -- Only attach after native registration has accepted a command actor.
  M.actors[#M.actors + 1] = spec
  if M.installed then start_listening(spec, M.saved) end
end

function M.install(rows)
  if M.installed then return end
  M.saved = rows
  for _, spec in ipairs(M.actors) do start_listening(spec, rows) end
  M.installed = true
end

return M
