-- A provider's own copy of the conversations. It reads the rows of the session, as
-- everybody does, so the provider can say what the model reads without asking anybody.
--
-- The lead's conversation is made of the facts of the conversation manager, and those of
-- agents in workflows of what is said to their models.
local agents = require("libs.conversation-history")
local json_decode = require("core.json_decode")
local manager = require("libs.conversation-manager")
local rows = require("libs.conversation-manager.rows")

local M = {}

function M.new()
  local store = manager.new()
  local reader = rows.reader(store)
  local fault -- why the lead's copy can't be used: the first fact that it couldn't add
  local of_agents = agents.new()
  local history = {}

  function history.observe(entry)
    local _, refused = reader.read(entry)
    fault = fault or refused
    local message = json_decode.shared(entry.payload)
    if type(message) == "table" and type(message.body) == "table" then agents.observe(of_agents, message.body) end
  end

  -- As the function of the store with this name, but after a fault the context is nil and
  -- what it was.
  function history:context(conversation_id, options)
    if agents.has(of_agents, conversation_id) then return agents.context(of_agents, conversation_id) end
    if fault then return nil, fault end
    return store:context(conversation_id, options)
  end

  -- Only those of agents.
  function history:to_compact(conversation_id) return agents.context(of_agents, conversation_id, true) end
  function history:used(conversation_id) return agents.used(of_agents, conversation_id) end

  -- Only the lead's.
  function history:peek(conversation_id)
    return store:peek(conversation_id)
  end

  return history
end

return M
