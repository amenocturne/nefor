-- The chat's own copy of every conversation, and what a new fact changes on
-- screen, as small actions for the chat to carry out (conversation.lua).
--
-- conversation-manager says every fact it records, of the lead and of all other
-- agents. They are added up here in the same way as there, so a conversation can be
-- drawn as a whole, when a saved session opens or after a rewind, and the inspector
-- can show what an agent's model read. What a conversation looks like is described
-- in libs/conversation-manager/domain.lua.

local input_cause = require("nefor.conversation_protocol").input_cause
local chat_text = require("nefor.chat_text")
local image = require("nefor.image_media")
local domain = require("libs.conversation-manager.domain")
local projection = require("libs.conversation-manager.projection")

local M = {}

-- `shown` is the id of the conversation on screen.
function M.new()
  return { by_id = {}, shown = nil }
end

-- Adds a recorded fact. Returns its conversation, or nothing if it is known already.
local function add_fact(state, body)
  if body.duplicate then return end
  local fact, id = body.event, body.event.conversation_id
  local conversation, failure = domain.fold(state.by_id[id], fact)
  if not conversation then
    error(("chat cannot add %s to %s at %s: %s"):format(fact.kind, id, fact.sequence, failure.code))
  end
  state.by_id[id] = conversation
  return conversation, fact
end

-- What the model read of a tool's result: the text, or why there is none. Also
-- where the whole output is, when the text is only a part of it.
function M.tool_result_text(state, conversation_id, call_id)
  return projection.tool_result_text(state.by_id[conversation_id], call_id)
end

-- === Messages ===

-- Diagnostic messages are for the model only, and discarded ones were tried and
-- thrown away. That can turn out after the text started to show.
local function hidden(message)
  return message.visibility ~= "transcript"
end

-- A finished workflow is told to the lead as a user message; it isn't one.
local function is_prompt(message)
  return message.role == "user" and message.status == "completed" and not hidden(message)
    and message.input_cause ~= input_cause.internal_async_completion
end

-- The prompts a rewind can return to, the oldest first, and the id of the last
-- message, which says where the conversation is now.
function M.rewind_targets(state)
  local conversation, prompts = state.by_id[state.shown], {}
  if not conversation then return prompts end
  for _, message in ipairs(conversation.messages) do
    local text = is_prompt(message) and conversation.branch[message.id] and chat_text.text(message)
    if text then prompts[#prompts + 1] = { message_id = message.id, text = text } end
  end
  return prompts, conversation.head
end

-- The pieces of a message that are of this kind.
local function pieces(message, kind)
  local list = {}
  for _, chunk in ipairs(message.chunks) do
    if chunk.kind == kind then list[#list + 1] = chunk.data end
  end
  return list
end

-- Text or reasoning of an answer, as it streams.
local function streams(act, message, kind, text)
  if text == "" then return end
  act(kind .. "_delta", { text = text, message_id = message.id, turn_id = message.turn_id })
end

local function completed(act, message)
  if is_prompt(message) then
    act("message", {
      text = chat_text.display_text({ role = "user", authored_prompt = message.authored_prompt, chunks = message.chunks,
        structured = pieces(message, "structured") }, nefor.json),
      message_id = message.id, turn_id = message.turn_id, submission_ids = message.submission_ids,
    })
  elseif message.role == "assistant" then
    act("assistant_completed", {
      text = table.concat(pieces(message, "text")), message_id = message.id, turn_id = message.turn_id,
      terminal = message.terminal,
    })
  end
end

-- === Tool calls ===

-- A conversation can record a call before it is known which tool it calls. It
-- shows once a later fact says so.
local function call_started(act, conversation, exchange)
  if (exchange.tool_name or "") == "" then return end
  act("tool_started", {
    exchange_id = exchange.id, name = exchange.tool_name, arguments = exchange.arguments or {},
    turn_id = conversation.message_by_id[exchange.message_id].turn_id,
  })
end

local function call_ended(act, conversation, exchange)
  if exchange.status ~= "result" and exchange.status ~= "error" then return end
  local output
  if exchange.allocation == "continuation" then
    -- The results of one answer share the room there is. How much of each the model
    -- reads is known when all are in.
    output = projection.result_content(conversation, exchange)
    if output == nil then return end
  else
    output = exchange.result
    if exchange.status == "error" then output = exchange.error end
  end
  if image.is_image(output) then output = "[Image result: " .. output.media_type .. "]" end
  act("tool_completed", {
    exchange_id = exchange.id, output = output, error = exchange.status == "error",
    completion_delivery = exchange.completion_delivery,
  })
end

local function calls_ended(act, conversation, message)
  for _, id in ipairs(message.exchange_ids) do call_ended(act, conversation, conversation.exchange_by_id[id]) end
end

-- === One fact ===

-- What a new fact does to the screen, by its kind.
local on = {}

function on.turn_started(act, _conversation, fact)
  act("turn_started", { turn_id = fact.turn_id })
end

local function turn_ended(act, conversation, fact)
  act(fact.kind, { turn_id = fact.turn_id, terminal = conversation.turn_by_id[fact.turn_id].terminal })
end
on.turn_completed, on.turn_failed, on.turn_interrupted = turn_ended, turn_ended, turn_ended

function on.message_started(act, conversation, fact)
  local message = conversation.message_by_id[fact.message_id]
  if message.role == "user" and not hidden(message) then act("rewind_cleared") end
end

function on.content_chunk_appended(act, conversation, fact)
  local message, chunk = conversation.message_by_id[fact.message_id], fact.chunk
  if message.role ~= "assistant" or hidden(message) then return end
  if chunk.kind == "text" or chunk.kind == "reasoning" then streams(act, message, chunk.kind, chunk.data) end
end

function on.message_completed(act, conversation, fact)
  local message = conversation.message_by_id[fact.message_id]
  if hidden(message) then return act("message_discarded", { message_id = message.id }) end
  completed(act, message)
  calls_ended(act, conversation, message)
end

function on.message_interrupted(act, conversation, fact)
  local message = conversation.message_by_id[fact.message_id]
  if hidden(message) then return act("message_discarded", { message_id = message.id }) end
  act("message_interrupted")
end

local function call_changed(act, conversation, fact)
  call_started(act, conversation, conversation.exchange_by_id[fact.exchange_id])
end
on.tool_exchange_started, on.tool_call_completed = call_changed, call_changed

local function result_recorded(act, conversation, fact)
  local exchange = conversation.exchange_by_id[fact.exchange_id]
  if exchange.allocation ~= "continuation" then return call_ended(act, conversation, exchange) end
  -- The last one of an answer brings the others with it.
  calls_ended(act, conversation, conversation.message_by_id[exchange.message_id])
end
on.tool_result_recorded, on.tool_error_recorded = result_recorded, result_recorded

function on.retry_started(act, _conversation, fact)
  act("retry_started", { retry_id = fact.retry_id, reason = fact.reason, provenance = fact.provenance, turn_id = fact.turn_id })
end

function on.response_usage_recorded(act, conversation)
  act("response_usage_updated", { response_usage = projection.response_usage(conversation) })
end

local function compaction_changed(act, conversation, fact)
  local compaction = conversation.compaction_by_id[fact.request_id]
  act("compaction_" .. compaction.status, { compaction = compaction })
end
on.context_compaction_requested = compaction_changed
on.context_compaction_completed = compaction_changed
on.context_compaction_failed = compaction_changed

-- === A whole conversation ===

-- `goes_on` is set when the rest of a saved session follows: an answer can still
-- be open then.
local function draw_answer(act, conversation, message, goes_on)
  streams(act, message, "reasoning", table.concat(pieces(message, "reasoning")))
  streams(act, message, "text", table.concat(pieces(message, "text")))
  for _, id in ipairs(message.exchange_ids) do call_started(act, conversation, conversation.exchange_by_id[id]) end
  if not (goes_on and message.status == "open") then completed(act, message) end
  calls_ended(act, conversation, message)
end

-- Clear the transcript and draw this conversation.
local function draw(act, conversation, goes_on)
  act("snapshot_reset")
  local turns = {}
  for _, message in ipairs(conversation.messages) do
    if conversation.branch[message.id] then
      if message.turn_id then turns[message.turn_id] = true end
      if hidden(message) then
        -- Not part of the transcript.
      elseif message.role == "assistant" then draw_answer(act, conversation, message, goes_on)
      else completed(act, message) end
    end
  end
  for _, turn in ipairs(conversation.turns) do
    if turns[turn.id] and turn.status ~= "open" then
      act("turn_restored", { turn_id = turn.id, status = turn.status, terminal = turn.terminal })
    end
  end
  for _, compaction in ipairs(conversation.compactions) do
    if conversation.branch[compaction.history_id] then
      act("compaction_" .. compaction.status, { compaction = compaction })
    end
  end
  act("response_usage_restored", { response_usage = projection.response_usage(conversation) })
end

function on.rewind_committed(act, conversation)
  draw(act, conversation)
  act("rewind_restored", { pending_edit = conversation.pending_edit })
end

-- === What the chat calls ===

-- Collects actions. `act(kind, fields)` adds one.
local function collector()
  local actions = {}
  return actions, function(kind, fields)
    fields = fields or {}
    fields.kind = kind
    actions[#actions + 1] = fields
  end
end

local function show(act, state, conversation)
  if state.shown == conversation.id then return false end
  state.shown = conversation.id
  act("active_changed", { conversation_id = conversation.id })
  return true
end

-- Adds a recorded fact, and returns what it does to the screen.
function M.recorded(state, body)
  local actions, act = collector()
  local conversation, fact = add_fact(state, body)
  if not conversation then return actions end
  if fact.kind == "active_selected" then show(act, state, conversation)
  elseif conversation.id == state.shown and on[fact.kind] then on[fact.kind](act, conversation, fact) end
  return actions
end

-- opening.lua reads the facts of a saved session in one of two ways: all of them,
-- and then the conversation they end with; or one by one, when workflow results
-- have to appear between the messages.

function M.add_saved_fact(state, body)
  local conversation, fact = add_fact(state, body)
  if conversation and fact.kind == "active_selected" then state.shown = conversation.id end
end

function M.saved_conversation(state)
  local actions, act = collector()
  if state.shown then
    act("active_changed", { conversation_id = state.shown })
    draw(act, state.by_id[state.shown])
  end
  return actions
end

function M.replay_saved_fact(state, body)
  local kind = body.event.kind
  if kind ~= "active_selected" then
    local actions = M.recorded(state, body)
    -- How a compaction ended is shown. That one was asked for is not.
    return kind == "context_compaction_requested" and {} or actions
  end
  local actions, act = collector()
  local conversation = add_fact(state, body)
  if not show(act, state, conversation) then return actions end
  draw(act, conversation, true)
  for i = #conversation.turns, 1, -1 do
    local turn = conversation.turns[i]
    if turn.status == "open" then act("restore_open_boundary", { turn_id = turn.id }); break end
  end
  return actions
end

return M
