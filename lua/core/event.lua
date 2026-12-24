-- Reads the messages on the bus.

local json_decode = require("core.json_decode")

local M = {}

local function body_of(message)
  local body = type(message) == "table" and message.body
  if type(body) == "table" and type(body.kind) == "string" then return body end
end

-- What an entry of the bus says: its `body` with the `kind`, and all of it as `decoded`. Nil
-- for one that isn't such a message, as some of the engine's own are.
function M.decode(entry)
  local message = json_decode.owned(entry.payload)
  local body = body_of(message)
  return body and { decoded = message, body = body, kind = body.kind }
end

-- An entry's kind alone, for a reader that has no use for most entries.
function M.kind(entry)
  local body = body_of((json_decode.shared(entry.payload)))
  return body and body.kind
end

return M
