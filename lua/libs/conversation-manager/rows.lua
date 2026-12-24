-- Reads the facts in the rows of a session: those of its file when it opens, and those on
-- the bus while it runs.
--
-- Only conversation-manager says that a fact is recorded; the first sessions didn't write
-- down who had said it. A fact only names an image: its bytes are in an earlier row, and
-- this puts them back (image-occurrences.lua).

local protocol = require("nefor.conversation_protocol")
local evidence = require("libs.conversation-manager.image-evidence")
local images = require("libs.conversation-manager.image-occurrences")

local M = {}

-- A reader that adds the facts to `store`.
function M.reader(store)
  local reader = { images = images.new(function(id) return store:peek(id) end) }
  local classify = evidence.reader()

  -- `saved`: whether the row is from a file. Returns the fact that the row adds, if it
  -- does; or nothing, and why it can't. For a new fact with an image that somebody wants
  -- recorded, a third value is for `reader.images`.
  function reader.read(entry, saved)
    local message = evidence.saved(entry.payload)
    if not message or entry.target then return end
    local body, by_manager = message.body, message.from == "conversation-manager"
    local lane = classify(entry, message, saved)
    local attempt, refused = reader.images:observe(lane, body, message.from)
    if refused then return nil, refused, attempt end
    if body.kind == protocol.fact_rejected.kind and by_manager then return nil, reader.images:reject(lane, body) end
    if body.kind ~= protocol.fact_recorded.kind then return nil, nil, attempt end
    if not by_manager then
      if not saved then return end
      if images.has_acceptance(body) then return nil, { code = "invalid_recorded_authority" } end
    end
    local event, unresolved, commit = reader.images:resolve(lane, body)
    if not event then return nil, unresolved end
    local conversation, impossible, known = store:apply_recorded(event)
    if not conversation then return nil, impossible end
    if commit then commit() end
    if not known then return event end
  end

  return reader
end

return M
