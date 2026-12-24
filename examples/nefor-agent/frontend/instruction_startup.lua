-- Hold the session back until it is known which instruction files apply to this
-- folder. The Git process says where the repository begins; until it does, or
-- fails, the first prompt would miss them.
local event = require("core.event")
local replay = require("libs.sessions.replay")

local M = {}

function M.new(opts)
  local state = "waiting for live " .. opts.peer .. ".hello"
  local hello = opts.peer .. ".hello"
  local reply = "waiting for the Git worktree root reply"
  local activate, discard, pending

  local function finish(failure)
    if not state then return end
    state = nil
    local open, abort = activate, discard
    activate, discard = nil, nil
    if not open then
      pending = failure and "discard" or "open"
    end
    if failure then
      if abort then abort() end
      opts.failed("Instruction scope startup failed: " .. failure)
    elseif open then
      open()
    end
  end

  local function prepared(ok, err)
    if ok then
      finish()
    else
      finish(err.message)
    end
  end

  -- Only this launch's bus can establish readiness. Remember an early hello
  -- but wait until the entire prefix has arrived before asking for the root.
  local through
  local ready = false
  local function receive(entry, position)
    if not state or state == reply then return end
    if not ready and replay.original_broadcast_step(entry) then
      local msg = event.decode(entry)
      ready = msg ~= nil and msg.kind == hello and msg.decoded.from == opts.peer and msg.decoded.type == "event"
    end
    if ready and position >= through then
      state = reply
      opts.prepare(opts.resolve, prepared)
    end
  end

  local function listen()
    through = nefor.bus.on_entry(receive, 1)
  end

  return {
    listen = listen,
    then_activate = function(open, abort)
      if state then
        activate, discard = open, abort
      else
        local action = pending
        pending = nil
        if action == "open" then open() elseif action == "discard" and abort then abort() end
      end
    end,
    process_lost = function(name, code)
      if not state or name ~= opts.peer then return end
      finish(name .. " exit (" .. code .. ") " .. state)
    end,
  }
end

return M
