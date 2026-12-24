-- Reads the facts in the rows of a session: those of its file when it opens, and those on
-- the bus while it runs. A fact only names an image; its bytes are in an earlier row
-- (images.lua).

local json_decode = require("core.json_decode")
local protocol = require("nefor.conversation_protocol")
local images_in = require("libs.conversation-manager.images")

local M = {}

-- A reader that adds the facts to `store`.
function M.reader(store)
  local reader = { images = images_in.new() }

  -- Returns the fact that the row adds, if it does; or nil, and why it can't.
  function reader.read(entry)
    local message = not entry.target and json_decode.shared(entry.payload)
    local body = type(message) == "table" and message.body
    if type(body) ~= "table" then return end
    reader.images:keep(body)
    if body.kind ~= protocol.fact_recorded.kind then return end
    local event, missing = reader.images:whole(json_decode.owned(entry.payload).body.event)
    if not event then return nil, missing end
    local conversation, refused, known = store:apply_recorded(event)
    if not conversation then return nil, refused end
    if not known then return event end
  end

  return reader
end

return M
