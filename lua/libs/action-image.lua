-- The images that tools read. A session has the bytes of one once, in the `action.result`
-- that brought them. There it gets a name, `occurrence`, and whatever is said of it later
-- has only the name.

local action = require("nefor.action_protocol")
local event = require("core.event")

local M = {}

-- What a message has in place of `image`.
function M.reference(image, occurrence)
  return { type = "media", media_type = image.media_type, filename = image.filename, occurrence = occurrence }
end

-- The image that `reference` names. `rows` are those of a session or of the bus, in their
-- order, and only the ones before the row number `before` are looked at. Returns nil and
-- what is wrong when none of them has it.
function M.read(rows, before, reference)
  for i = 1, before - 1 do
    local row = rows[i]
    -- The first row of a session's file is no message.
    if row.payload and event.kind(row) == action.result.kind then
      local body = event.decode(row).body
      if body.image_occurrence == reference.occurrence then return body.output end
    end
  end
  return nil, "no earlier row has the image " .. tostring(reference.occurrence)
end

return M
