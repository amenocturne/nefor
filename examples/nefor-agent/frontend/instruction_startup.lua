local event = require("core.event")
local replay = require("libs.sessions.replay")

local M = {}

function M.install(opts)
  local state = "waiting for live " .. opts.peer .. ".hello"
  local hello = opts.peer .. ".hello"
  local reply = "waiting for the Git worktree root reply"
  local activate, discard, cancel

  local function finish(failure)
    if not state then return end
    state = nil
    if cancel then cancel() end
    local open, abort = activate, discard
    activate, discard = nil, nil
    if failure then
      if abort then abort() end
      opts.failed("Instruction scope startup failed: " .. failure)
    else
      open()
    end
  end

  -- The readiness budget starts after the saved rows have been folded.
  local function timeout()
    if not state then return false end
    finish("startup deadline expired " .. state)
    return true
  end
  if opts.timeout_ms then
    nefor.engine.defer(function()
      if state then cancel = nefor.process.after(math.max(1, math.floor(opts.timeout_ms)), timeout) end
    end)
  end
  -- A hello announces readiness for this launch even if it preceded attachment.
  -- Imported rows cannot establish readiness for the current process.
  nefor.bus.on_event(hello, function(entry)
    if not state or state == reply or not replay.original_broadcast_step(entry) then return end
    local msg = event.decode(entry)
    if msg and msg.kind == hello and msg.decoded.from == opts.peer and msg.decoded.type == "event" then
      state = reply
      opts.prepare(opts.resolve, function(ok, err)
        if ok then finish() else finish(err.message) end
      end)
    end
  end)
  return {
    timeout = timeout,
    then_activate = function(open, abort) activate, discard = open, abort end,
    on_process_observation = function(observation)
      if not state or observation.peer ~= opts.peer then return end
      local detail = observation.reason or observation.outcome
      finish(opts.peer .. " " .. observation.kind .. " (" .. tostring(detail.message or detail.kind) .. ") " .. state)
    end,
  }
end

return M
