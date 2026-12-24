-- A provider's own copy of the conversations. It reads the rows of the session, as
-- everybody does, so the provider can say what the model reads without asking anybody.
local rows = require("libs.conversation-manager.rows")
local manager = require("libs.conversation-manager")

local M = {}

function M.new()
  local store = manager.new()
  local reader = rows.reader(store)
  local fault -- why the copy can't be used: the first fact that it couldn't add
  local history = {}

  -- Reads a row; `saved`, if it is from the session's file.
  function history.observe(entry, saved)
    local _, refused = reader.read(entry, saved)
    fault = fault or refused
  end

  -- As the functions of the store with these names; after a fault nil and what it was.
  function history:context(conversation_id, options)
    if fault then return nil, fault end
    return store:context(conversation_id, options)
  end

  function history:peek(conversation_id)
    if fault then return nil, fault end
    return store:peek(conversation_id)
  end

  return history
end

return M
