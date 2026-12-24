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
local domain = require("libs.conversation-manager.domain")
local projection = require("libs.conversation-manager.projection")
local images = require("libs.conversation-manager.image-occurrences")
local rows = require("libs.conversation-manager.rows")
local context_commands = require("libs.conversation-manager.context-commands")
local provider_requests = require("libs.conversation-manager.provider-requests")

local M = {}

-- Whether the conversations in these rows of a session file can be read, or nil and why
-- not. This comes before any actor reads the file.
function M.validate_import(saved)
  local reader = rows.reader(manager.new())
  for index, entry in ipairs(saved) do
    local _, refused = reader.read(entry, true)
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
    if chosen.provider and chosen.model then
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
  options = options or {}
  local store = options.store or manager.new()
  local now, emit = options.now or nefor.engine.now, options.emit or nefor.engine.send
  local session_id, started = options.session_id, false
  local active_id -- the conversation of the session
  local reader = rows.reader(store)

  local function send(body)
    emit(nefor.json.encode { type = "event", from = "conversation-manager", ts = now(), body = body })
  end

  -- Records a fact and tells everybody. Returns it, or nil and why it can't be recorded.
  -- `attempt` is for its image, if it has one.
  local function record(fact, attempt)
    local conversation, refused, known, event = store:append(fact)
    if not conversation then return nil, refused end
    local said = event
    if attempt then
      said = attempt.action and domain.copy(attempt.fact) or images.recorded_event(event)
      said.sequence = event.sequence
    end
    send(protocol.fact_recorded { event = said, duplicate = known, session_id = session_id,
      image_acceptance = attempt and reader.images:receipt(attempt) })
    return event
  end

  -- `attempt` and `refused` are what the reader said of an image in the fact.
  local function append(fact, attempt, refused)
    local whole = fact
    if attempt then
      whole, refused = reader.images:prepare(attempt)
    elseif images.is_image_append { kind = protocol.fact_append.kind, fact = fact } then
      refused = refused or { code = "invalid_image_occurrence" }
    end
    if not refused then _, refused = record(whole, attempt) end
    if refused then
      send(protocol.fact_rejected { event_id = fact.event_id, conversation_id = fact.conversation_id,
        code = refused.code, context = refused.context, image_acceptance = attempt and reader.images:receipt(attempt) })
    end
  end

  local on = {}

  on[protocol.tool_settlement_pending.kind] = function(body, entry, from)
    local fact = options.settlement_ingress and options.settlement_ingress.take(entry, from, body)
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

  local about_context, give_up = context_commands.handlers(store, record, send)
  for kind, handle in pairs(about_context) do on[kind] = handle end
  for kind, handle in pairs(provider_requests.handlers(store, record, send)) do on[kind] = handle end

  on[session_protocol.session_start.kind] = function(body)
    if started then return end
    started, session_id = true, session_id or body.session_id
    -- The nefor that ran these is gone. Until they end, no model can be asked.
    for _, conversation in pairs(store:all()) do
      local pending = domain.pending_compaction(conversation)
      if pending then give_up(pending, "Nefor stopped before this compaction finished. The full conversation is kept.") end
    end
  end

  local actor = { name = "conversation-manager" }

  -- The rows of the session so far; the first `file_count` are from its file.
  function actor.read_old(entries, file_count)
    for i, entry in ipairs(entries) do
      local event = reader.read(entry, i <= file_count)
      if event and event.kind == "active_selected" then active_id = event.conversation_id end
    end
  end

  function actor.receive_msg(entry)
    local message = json_decode.shared(entry.payload)
    local body = type(message) == "table" and message.body
    if type(body) ~= "table" then return end
    -- The manager hears itself too. Only an image is followed until its fact is recorded.
    if body.kind == protocol.fact_recorded.kind and not images.has_acceptance(body) then return end
    local _, refused, attempt = reader.read(entry)
    if body.kind == protocol.fact_append.kind then
      append(json_decode.owned(entry.payload).body.fact or {}, attempt, refused)
    elseif on[body.kind] then
      on[body.kind](json_decode.owned(entry.payload).body, entry, message.from)
    end
  end

  actor._internals = { store = store, active_conversation_id = function() return active_id end }
  return actor
end

return M
