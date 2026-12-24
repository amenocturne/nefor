-- conversation-manager, the actor that keeps the conversations of the session.
--
-- Who has something to write down sends `conversation.fact.append`. The manager gives the
-- fact its number and says `conversation.fact.recorded`, or `.rejected` with a code when
-- the conversation can't have it. That is the only message about what is in a
-- conversation: the chat, the providers and the lead loop listen to it, and the session
-- file keeps it.
--
--   conversation.fact.append        a new fact
--   conversation.active.set         this is the conversation of the session
--   conversation.rewind.request     back to an earlier prompt
--   conversation.context.request    where a conversation is, and how full its context
--   conversation.context.*          notices and compactions (context-commands.lua)
--   conversation.provider.*         requests to the model (provider-requests.lua)

local protocol = require("nefor.conversation_protocol")
local session_protocol = require("nefor.session_protocol")
local json_decode = require("core.json_decode")
local manager = require("libs.conversation-manager")
local projection = require("libs.conversation-manager.projection")
local images = require("libs.conversation-manager.images")
local left_open = require("libs.conversation-manager.left-open")
local rows = require("libs.conversation-manager.rows")
local context_commands = require("libs.conversation-manager.context-commands")
local provider_requests = require("libs.conversation-manager.provider-requests")

local M = {}

-- Whether the conversations in these rows of a session file can be read, or nil and why
-- not. This comes before any actor reads the file.
function M.validate_import(saved)
  local reader = rows.reader(manager.new())
  for index, entry in ipairs(saved) do
    local _, refused = reader.read(entry)
    if refused then
      return nil, ("conversation fact rejected at line %d: %s"):format(index + 1, refused.code)
    end
  end
  return true
end

-- The model of the last turn, for a session that goes on. Without it, the one that the
-- conversation began with would be used again.
local function last_generation(conversation)
  for i = #conversation.turns, 1, -1 do
    local chosen = conversation.turns[i].provenance
    if chosen.provider then
      return { provider = chosen.provider, model = chosen.model, reasoning_effort = chosen.reasoning_effort }
    end
  end
end

-- `options`:
--
--   session_id           the session, if it is known already
--   settlement_ingress   where tool results wait that don't go over the bus
--                        (settlement-ingress.lua)
--   store, emit, now     for tests: the store to use, and what to send with
function M.build(options)
  local store = options.store or manager.new()
  local now, emit = options.now or nefor.engine.now, options.emit or nefor.engine.send
  local session_id = options.session_id
  local active_id -- the conversation of the session
  local reader = rows.reader(store)

  local function send(body)
    emit(nefor.json.encode { type = "event", from = "conversation-manager", ts = now(), body = body })
  end

  -- Records a fact and tells everybody. Returns it, or nil and why it can't be recorded.
  local function record(fact)
    local whole, missing = reader.images:whole(fact)
    if not whole then return nil, missing end
    local conversation, refused, known, event = store:append(whole)
    if not conversation then return nil, refused end
    fact.sequence = event.sequence
    send(protocol.fact_recorded { event = images.described(fact), duplicate = known, session_id = session_id })
    return event
  end

  local function append(fact)
    local event, refused = record(fact)
    if event then return end
    send(protocol.fact_rejected { event_id = fact.event_id, conversation_id = fact.conversation_id,
      code = refused.code, context = refused.context })
  end

  local on = {}

  on[protocol.fact_append.kind] = function(body) append(body.fact or {}) end

  on[protocol.tool_settlement_pending.kind] = function(body)
    local fact = options.settlement_ingress and options.settlement_ingress.take(body.token)
    if fact then append(fact) end
  end

  on[protocol.active_set.kind] = function(body)
    if record { event_id = "active:" .. body.request_id, conversation_id = body.conversation_id, kind = "active_selected" } then
      active_id = body.conversation_id
    end
  end

  on[protocol.rewind_request.kind] = function(body)
    local event, refused = record { event_id = "rewind:" .. body.request_id, conversation_id = body.conversation_id,
      kind = "rewind_committed", request_id = body.request_id, target_history_id = body.message_id,
      expected_head = body.expected_head }
    if event then return end
    send(protocol.rewind_rejected { request_id = body.request_id, conversation_id = body.conversation_id,
      code = refused.code, context = refused.context })
  end

  -- With `scope = "active_lead"` it is about the conversation of the session, for the
  -- lead loop that opens it again. `min_watermark` is a fact that the sender knows of.
  on[protocol.context_request.kind] = function(body)
    local id, last = body.conversation_id, nil
    if body.scope == "active_lead" then id = active_id end
    local conversation = id and store:peek(id)
    if conversation and body.scope == "active_lead" then last = last_generation(conversation) end
    local context = conversation and projection.summary(conversation, last or { provider = body.provider, model = body.model })
    if context and body.min_watermark and context.watermark < body.min_watermark then
      return send(protocol.query_rejected { request_id = body.request_id, code = "conversation_watermark_stale" })
    end
    send(protocol.context_snapshot { request_id = body.request_id, conversation_id = id, found = context ~= nil,
      context = context, last_generation = last })
  end

  for kind, handle in pairs(context_commands.handlers(store, record, send)) do on[kind] = handle end
  for kind, handle in pairs(provider_requests.handlers(store, record, send)) do on[kind] = handle end

  on[session_protocol.session_start.kind] = function(body)
    session_id = session_id or body.session_id
    for _, conversation in pairs(store:all()) do left_open.close(conversation, record) end
  end

  local actor = { name = "conversation-manager" }

  -- The rows of the session so far.
  function actor.read_old(entries)
    for _, entry in ipairs(entries) do
      local event = reader.read(entry)
      if event and event.kind == "active_selected" then active_id = event.conversation_id end
    end
  end

  function actor.receive_msg(entry)
    local message = json_decode.shared(entry.payload)
    local body = type(message) == "table" and message.body
    if type(body) ~= "table" then return end
    reader.images:keep(body)
    if on[body.kind] then on[body.kind](json_decode.owned(entry.payload).body) end
  end

  actor._internals = { store = store, active_conversation_id = function() return active_id end }
  return actor
end

return M
