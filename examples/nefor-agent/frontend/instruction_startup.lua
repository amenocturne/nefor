-- Hold the session back until it is known which instruction files apply to this
-- folder. The Git process says where the repository begins; until it does, or
-- fails, the first prompt would miss them.
--
--   the Git process is there ──> asked for the root ──> open the session
--                                                  └──> or give up, and say why
local event = require("core.event")
local replay = require("libs.sessions.replay")

local M = {}

-- `opts` has the `peer` to wait for, `prepare` and `resolve`, which find the root, and
-- `failed`, which hears why that didn't work.
function M.new(opts)
  local peer_is_there, asked = false, false
  local result           -- "open" or "discard", once the root is known or can't be
  local open, discard    -- what the caller wants done then

  local function go_on()
    if not result or not open then return end
    if result == "open" then open()
    elseif discard then discard() end
  end

  local function prepared(ok, err)
    result = ok and "open" or "discard"
    go_on()
    if not ok then opts.failed("Instruction scope startup failed: " .. err.message) end
  end

  local function says_hello(entry)
    if not replay.broadcast_step(entry) then return false end
    local message = event.decode(entry)
    return message ~= nil and message.kind == opts.peer .. ".hello" and message.decoded.from == opts.peer
  end

  -- What was on the bus already is read to its end before the root is asked for.
  local through
  local function receive(entry, position)
    if asked then return end
    peer_is_there = peer_is_there or says_hello(entry)
    if peer_is_there and position >= through then
      asked = true
      opts.prepare(opts.resolve, prepared)
    end
  end

  return {
    listen = function() through = nefor.bus.on_entry(receive, 1) end,
    then_activate = function(activate, give_up)
      open, discard = activate, give_up
      go_on()
    end,
  }
end

return M
