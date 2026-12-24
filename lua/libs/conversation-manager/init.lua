-- Keeps the conversations of a session, the lead's and those of all other agents.
--
--   node, chat, … ──a fact──> runtime.lua ──> append ──> everybody hears it, with its number
--   session file ──its rows──> rows.lua ──> apply_recorded
--
-- What is where:
--
--   domain.lua       what a conversation is, and what each fact changes in it
--   projection.lua   what the model reads of it
--   this file        the store: facts in, conversations out
--   runtime.lua      the actor that has the store of the session. A config starts it, and
--                    everything that is recorded goes through it; with
--                    context-commands.lua, provider-requests.lua and left-open.lua
--   rows.lua         reads facts from the rows of a session; the images are in
--                    image-occurrences.lua and image-evidence.lua
--   settlement-ingress.lua   how the results of tools get here without the bus
--
-- Whoever writes a turn down uses libs/conversation-facts.lua. A provider keeps its own
-- conversations with libs/provider-history.lua, and the chat with domain.lua directly.

local domain = require("libs.conversation-manager.domain")
local projection = require("libs.conversation-manager.projection")

local M = { domain = domain }

-- Whether an event is this fact. The store gave the event its number.
local function records(event, fact)
  local original = {}
  for key, value in pairs(event) do original[key] = value end
  original.sequence = fact.sequence
  return domain.equal(original, fact)
end

function M.new()
  local conversations, events = {}, {} -- by their ids
  local store = {}

  local function add(event)
    local conversation, refused = domain.fold(conversations[event.conversation_id], event)
    if not conversation then return nil, refused end
    conversations[conversation.id], events[event.event_id] = conversation, event
    return conversation, nil, false, event
  end

  -- The fact with this id is there already. The same fact again changes nothing.
  local function again(event, fact)
    if records(event, fact) then return conversations[event.conversation_id], nil, true, event end
    return domain.error("event_id_conflict", { event_id = fact.event_id, conversation_id = fact.conversation_id,
      existing_conversation_id = event.conversation_id })
  end

  -- Adds a new fact, and gives it the next number of its conversation. Returns the
  -- conversation, or nil and why not; then whether the fact was known; and the fact as it
  -- is recorded.
  function store:append(fact)
    if not (fact.event_id and fact.conversation_id) then return domain.error("fact_without_id") end
    if events[fact.event_id] then return again(events[fact.event_id], fact) end
    local conversation, event = conversations[fact.conversation_id], {}
    for key, value in pairs(fact) do event[key] = value end
    event.sequence = conversation and conversation.last_sequence + 1 or 1
    return add(event)
  end

  -- Adds a fact that has its number, from a session file or from the manager.
  function store:apply_recorded(event)
    if not events[event.event_id] then return add(event) end
    domain.read_positions(conversations[event.conversation_id], event)
    return again(events[event.event_id], event)
  end

  -- A conversation, to read and not to change.
  function store:peek(conversation_id)
    return conversations[conversation_id]
  end

  -- What the model reads of it (projection.lua); nothing if there is no such conversation.
  function store:context(conversation_id, options)
    local conversation = conversations[conversation_id]
    return conversation and projection.context(conversation, options)
  end

  -- All of them, by their ids.
  function store:all()
    return conversations
  end

  return store
end

return M
