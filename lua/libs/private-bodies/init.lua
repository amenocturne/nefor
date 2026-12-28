-- Bodies that stay off the bus.
--
-- What only one actor needs can be long: a file, a whole prompt. On the bus every actor
-- would read it and the session would save it. So the bus gets a receipt, a short message
-- with a token, and the body waits here until its reader comes to the receipt.
--
-- It isn't handed over at once: then it would overtake what was said on the bus before
-- it, such as a cancellation.
local envelope = require("core.envelope")

local M = {}

function M.new()
  local waiting = {} -- the bodies, by the token of their receipt
  local bodies = {}

  -- `from` puts this receipt on the bus instead of the body.
  function bodies.leave(from, receipt, body)
    receipt.token = envelope.uuid_lite()
    waiting[receipt.token] = body
    envelope.emit_as(from, nil, receipt)
  end

  -- The body of a receipt, once. With `kinds`, only a body of one of these.
  function bodies.take(receipt, kinds)
    local body = waiting[receipt.token]
    if not body or (kinds and not kinds[body.kind]) then return end
    waiting[receipt.token] = nil
    return body
  end

  return bodies
end

return M
