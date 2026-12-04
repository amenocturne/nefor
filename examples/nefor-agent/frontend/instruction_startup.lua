local engine = require("nefor.engine_protocol")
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

  -- The timer and the hello both run on the live owner; neither waits in init.
  local function timeout()
    if not state then return false end
    finish("startup deadline expired " .. state)
    return true
  end
  if opts.timeout_ms then
    cancel = nefor.process.after(math.max(1, math.floor(opts.timeout_ms)), timeout)
  end
  local historical = replay.reader()
  nefor.bus.on_event("*", function(entry, before_attachment)
    if not state or before_attachment then return end
    local msg = event.decode(entry)
    if not msg or historical(entry, msg.decoded) then return end
    if msg.kind == hello and state ~= reply and msg.decoded.from == opts.peer
        and msg.decoded.type == "event" and replay.original_broadcast_step(entry) then
      state = reply
      opts.prepare(opts.resolve, function(ok, err)
        if ok then finish() else finish(err.message) end
      end)
    elseif entry.origin == "engine" and msg.decoded.from == "engine" and msg.body.plugin == opts.peer
        and (msg.kind == engine.plugin_transport_failed.kind or msg.kind == engine.plugin_delivery_lost.kind
          or msg.kind == engine.plugin_process_terminated.kind) then
      local detail = msg.body.reason or msg.body.outcome or {}
      finish(opts.peer .. " " .. msg.kind .. " (" .. tostring(detail.message or detail.kind or "unknown") .. ") " .. state)
    end
  end)
  return { timeout = timeout, then_activate = function(open, abort) activate, discard = open, abort end }
end

return M
