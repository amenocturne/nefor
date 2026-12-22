-- What happens in the conversation on screen, as small actions for the chat to
-- carry out (`on_conversation` in controller.lua).
--
-- conversation-manager says two things about every fact it records:
--
--   conversation.fact.recorded     the fact itself. Each conversation is folded
--                                  into a copy kept here, to draw all of it
--                                  when a saved session opens or after a rewind.
--   conversation.projection.delta  what the fact changes for a reader. For the
--                                  conversation on screen it becomes actions.
--
-- A delta doesn't repeat the text of a tool result. It says where one belongs,
-- and the text comes from the copy.

local conversation_protocol = require("nefor.conversation_protocol")
local completed_text = require("nefor.completed_text_projection")
local chat_text = require("nefor.chat_text")
local image = require("nefor.image_media")
local images = require("libs.conversation-manager.image-occurrences")
local domain = require("libs.conversation-manager.domain")
local canonical_projection = require("libs.conversation-manager.projection")

local M = {}

local function copy_map(source)
  local out = {}
  for key, value in pairs(source or {}) do out[key] = value end
  return out
end

local function initial(active_conversation_id, facts)
  return {
    active_conversation_id = active_conversation_id,
    messages = {},     -- by id, what later changes need to know about each
    user_prompts = {}, -- what a rewind can return to
    history_head = {},
    pending_edit = nil, -- the prompt a rewind returned to, until it is sent again
    -- Shared by every state that follows. `rewinds` and `tool_text` keep what
    -- a delta still to come will ask for, by conversation and sequence.
    facts = facts or { conversations = {}, rewinds = {}, tool_text = {} },
  }
end

function M.new()
  return initial(nil)
end

local function action(actions, kind, fields)
  local value = { kind = kind }
  for key, item in pairs(fields or {}) do value[key] = item end
  actions[#actions + 1] = value
end

-- === Messages ===

-- Diagnostic messages are for the model only, and discarded ones were tried
-- and thrown away. Neither is part of the transcript, which may turn out after
-- the text started to show.
local function hidden(message)
  return message.visibility == "diagnostic" or message.visibility == "discarded"
end

local function record_message(state, message)
  local previous = state.messages[message.id] or {}
  state.messages[message.id] = {
    role = message.role,
    turn_id = message.turn_id,
    authored_prompt = message.authored_prompt or previous.authored_prompt,
    display_text = message.display_text or previous.display_text,
    visibility = message.visibility or previous.visibility,
    streamed = previous.streamed,
  }
  if message.history_id then state.history_head = message.history_id end
end

-- A message ended. Says whether it is part of the transcript; if it isn't,
-- what was already shown of it is taken back.
local function settle_message(state, actions, message)
  local was_shown = (state.messages[message.id] or {}).streamed
  record_message(state, message)
  if not hidden(message) then return true end
  if was_shown then action(actions, "message_discarded", { message_id = message.id }) end
  return false
end

local function remember_user_prompt(state, message)
  if not message.history_id or message.status ~= "completed" then return end
  local text = chat_text.text(message)
  if text then state.user_prompts[#state.user_prompts + 1] = { message_id = message.id, text = text } end
end

-- A finished workflow is told to the lead as a user message; it isn't one.
local function user_message(state, actions, message)
  if message.input_cause == conversation_protocol.input_cause.internal_async_completion then return end
  local text = chat_text.display_text(message, nefor.json)
  if text == "" then text = state.messages[message.id].display_text or "" end
  remember_user_prompt(state, message)
  action(actions, "message", {
    text = text, message_id = message.id, turn_id = message.turn_id, submission_ids = message.submission_ids,
  })
end

local function assistant_message(actions, message)
  action(actions, "assistant_completed", {
    text = message.text or "", message_id = message.id, turn_id = message.turn_id, terminal = message.terminal,
  })
end

-- === Tool calls ===

local function tool_started(actions, exchange, id, turn_id)
  local arguments = exchange.arguments
  if type(arguments) == "table" then arguments = arguments.arguments or arguments.args or arguments end
  action(actions, "tool_started", {
    exchange_id = id, name = exchange.name, arguments = arguments or {}, turn_id = turn_id,
  })
end

-- Results that share one budget ("continuation") get their final text only when
-- all of their round are in. They arrive as tool messages instead.
local function tool_ended(actions, exchange)
  if exchange.allocation == "continuation" then return end
  local failed = exchange.status == "error"
  if not failed and exchange.status ~= "result" then return end
  local output = exchange.result
  if failed then output = exchange.error end
  if image.is_image_reference(output) or images.is_image_metadata(output) then output = nil end
  action(actions, "tool_completed", {
    exchange_id = exchange.id, output = output, error = failed, completion_delivery = exchange.completion_delivery,
  })
end

local function tool_message(actions, message)
  if message.tool_allocation ~= "continuation" or hidden(message) then return end
  local output = message.content
  if message.tool_image_media_type then output = "[Image result: " .. message.tool_image_media_type .. "]" end
  if output == nil then return end
  action(actions, "tool_completed", {
    exchange_id = message.tool_exchange_id, output = output, error = message.tool_error,
    completion_delivery = message.completion_delivery,
  })
end

-- === A whole conversation ===

local function index_exchanges(conversation)
  local by_id, by_call_id, has_message = {}, {}, {}
  for _, exchange in ipairs(conversation.exchanges) do
    by_id[exchange.id] = exchange
    if exchange.tool_call_id then by_call_id[exchange.tool_call_id] = exchange end
  end
  for _, message in ipairs(conversation.messages) do
    if message.role == "tool" and message.tool_call_id then has_message[message.tool_call_id] = true end
  end
  return function(id, call_id) return by_id[id] or by_call_id[call_id or id] end, has_message
end

-- `open` is set for a message of a saved session that later rows continue.
local function draw_assistant(state, actions, message, find_exchange, has_message, open)
  local id, turn_id = message.id, message.turn_id
  if message.reasoning and message.reasoning ~= "" then
    action(actions, "reasoning_delta", { text = message.reasoning, message_id = id, turn_id = turn_id })
    state.messages[id].streamed = open
  end
  if message.text and message.text ~= "" then
    action(actions, "text_delta", { text = message.text, message_id = id, turn_id = turn_id })
    state.messages[id].streamed = open
  end
  local calls = message.tool_calls or {}
  for _, call in ipairs(calls) do
    local exchange = find_exchange(call.id)
    -- A call still being written has no name yet; the row that completes it does.
    if call.name and call.name ~= "" then
      tool_started(actions, {
        name = call.name, arguments = (exchange or call).arguments,
      }, exchange and exchange.id or call.id, turn_id)
    end
  end
  if not open then assistant_message(actions, message) end
  for _, call in ipairs(calls) do
    local exchange = find_exchange(call.id)
    if exchange and not has_message[exchange.tool_call_id] then tool_ended(actions, exchange) end
  end
end

-- Clear the transcript and draw this conversation. `restoring` is set when
-- later rows of a saved session follow.
local function draw_conversation(state, actions, conversation, restoring)
  state.messages, state.user_prompts = {}, {}
  state.history_head = conversation.history_head or {}
  state.pending_edit = conversation.pending_edit
  action(actions, "snapshot_reset")

  local find_exchange, has_message = index_exchanges(conversation)
  for _, message in ipairs(conversation.messages) do
    record_message(state, message)
    if hidden(message) then
      -- Not part of the transcript.
    elseif message.role == "user" then
      user_message(state, actions, message)
    elseif message.role == "assistant" then
      draw_assistant(state, actions, message, find_exchange, has_message, restoring and message.status == "open")
    elseif message.role == "tool" then
      tool_message(actions, message)
      local exchange = find_exchange(message.tool_exchange_id, message.tool_call_id)
      if exchange then tool_ended(actions, exchange) end
    end
  end
  for _, turn in ipairs(conversation.turns) do
    if turn.status ~= "open" then
      action(actions, "turn_restored", { turn_id = turn.id, status = turn.status, terminal = turn.terminal })
    end
  end
  for _, compaction in ipairs(conversation.compactions) do
    action(actions, "compaction_" .. compaction.status, { compaction = compaction })
  end
  action(actions, "response_usage_restored", { response_usage = conversation.response_usage })
  if conversation.pending_edit then
    action(actions, "rewind_restored", { pending_edit = conversation.pending_edit })
  end
end

-- === One change ===

local on_change = {}

function on_change.turn_started(_state, actions, change)
  action(actions, "turn_started", { turn_id = change.turn_id })
end

function on_change.message_started(state, actions, change)
  record_message(state, change.message)
  if state.pending_edit and change.message.role == "user" then
    state.pending_edit = nil
    action(actions, "rewind_cleared")
  end
end

function on_change.content_chunk_appended(state, actions, change)
  local message, chunk = state.messages[change.message_id], change.chunk
  if not message or hidden(message) then return end
  message = copy_map(message)
  state.messages[change.message_id] = message
  if message.role == "user" then
    if chunk.kind == "structured" and not message.display_text then
      message.display_text = chat_text.display_text(
        { role = "user", authored_prompt = message.authored_prompt, structured = { chunk.data } }, nefor.json)
    end
  elseif message.role == "assistant" and type(chunk.data) == "string" and chunk.data ~= "" then
    message.streamed = true
    if chunk.kind == "text" or chunk.kind == "reasoning" then
      action(actions, chunk.kind .. "_delta", {
        text = chunk.data, message_id = change.message_id, turn_id = message.turn_id,
      })
    end
  end
end

function on_change.message_completed(state, actions, change)
  local message = change.message
  if not settle_message(state, actions, message) then return end
  if message.role == "user" then user_message(state, actions, message)
  elseif message.role == "assistant" then assistant_message(actions, message)
  elseif message.role == "tool" then tool_message(actions, message) end
end

function on_change.message_interrupted(state, actions, change)
  if not settle_message(state, actions, change.message) then return end
  tool_message(actions, change.message)
  action(actions, "message_interrupted")
end

function on_change.tool_exchange_started(_state, actions, change)
  tool_started(actions, change.exchange, change.exchange.id, change.turn_id)
end
on_change.tool_call_completed = on_change.tool_exchange_started

function on_change.tool_result_recorded(_state, actions, change)
  tool_ended(actions, change.exchange)
end
on_change.tool_error_recorded = on_change.tool_result_recorded

function on_change.retry_started(_state, actions, change)
  action(actions, "retry_started", { retry = change.retry, turn_id = change.turn_id })
end

local function turn_ended(_state, actions, change)
  action(actions, change.kind, { turn_id = change.turn_id, terminal = change.terminal })
end
on_change.turn_completed, on_change.turn_failed, on_change.turn_interrupted = turn_ended, turn_ended, turn_ended

function on_change.response_usage_recorded(_state, actions, change)
  action(actions, "response_usage_updated", { response_usage = change.response_usage })
end

local function compaction_changed(_state, actions, change)
  action(actions, change.kind:gsub("^context_", ""), { compaction = change.compaction })
end
on_change.context_compaction_pending = compaction_changed
on_change.context_compaction_completed = compaction_changed
on_change.context_compaction_failed = compaction_changed

function on_change.conversation_interrupted(_state, actions)
  action(actions, "conversation_interrupted")
end

function on_change.conversation_failed(_state, actions, change)
  local terminal = change.terminal or {}
  local message
  for _, field in ipairs { "error", "message", "reason" } do
    if not message and type(terminal[field]) == "string" then message = terminal[field] end
  end
  action(actions, "conversation_failed", { terminal = terminal, message = message })
end

-- === Facts and deltas ===

-- Add a fact to the copy of its conversation. Keeps what the fact's delta will
-- need as it is now, because more facts can arrive before that delta.
local function fold_fact(facts, body, saved)
  if body.duplicate then return end
  local fact, id = body.event, body.event.conversation_id
  -- A saved image is not read back. Marking it keeps its size out of the budget
  -- the other tool results share.
  if saved and fact.kind == "tool_result_recorded" and images.is_image_metadata(fact.result) then
    fact = copy_map(fact)
    fact.result = copy_map(fact.result)
    fact.result.occurrence = fact.event_id
  end
  local folded, failure = domain.fold(facts.conversations[id], fact)
  if not folded then
    error(("chat cannot fold %s at %s:%s: %s"):format(fact.kind, id, fact.sequence, failure.code))
  end
  facts.conversations[id] = folded
  local function keep(kept, value)
    kept[id] = kept[id] or {}
    kept[id][fact.sequence] = value
  end
  local tool_text = canonical_projection.capture_tool_text(folded, fact)
  if tool_text then keep(facts.tool_text, tool_text) end
  if fact.kind == "rewind_committed" then keep(facts.rewinds, canonical_projection.transcript(folded)) end
  return folded, fact
end

-- What a delta changes on screen, with the tool texts it refers to, and the
-- conversation a rewind returned to. Nothing for another conversation.
local function change_on_screen(state, body)
  local id, sequence = body.conversation_id, body.sequence
  local on_screen = id ~= nil and id == state.active_conversation_id
  local change = body.change
  if change.completed_text_message ~= nil then
    if not on_screen then return end
    change = completed_text.decode(change)
  end
  local texts = state.facts.tool_text[id]
  local resolved, consumed = canonical_projection.resolve_tool_text(change, texts and sequence and texts[sequence])
  if not resolved then return end
  local rewound
  if resolved.kind == "rewind_committed" then
    local rewinds = state.facts.rewinds[id] or {}
    rewound = rewinds[sequence]
    if not rewound then return end
    rewinds[sequence] = nil
  end
  if sequence then canonical_projection.retire_tool_text(texts, sequence, consumed) end
  if on_screen then return resolved, rewound end
end

-- Returns the next state and the actions.
function M.reduce(previous, body)
  if body.kind == conversation_protocol.fact_recorded.kind then
    fold_fact(previous.facts, body)
    return previous, {}
  end
  if body.kind == conversation_protocol.active_changed.kind then
    local id = body.conversation_id
    if not id or id == "" then return initial(nil, previous.facts), { { kind = "active_cleared" } } end
    if previous.active_conversation_id == id then return previous, {} end
    return initial(id, previous.facts), { { kind = "active_changed", conversation_id = id } }
  end

  local change, rewound = change_on_screen(previous, body)
  if not change then return previous, {} end
  local state, actions = copy_map(previous), {}
  state.messages, state.user_prompts = copy_map(previous.messages), copy_map(previous.user_prompts)
  if rewound then
    draw_conversation(state, actions, rewound)
    return state, actions
  end
  if on_change[change.kind] then on_change[change.kind](state, actions, change) end
  for _, message in ipairs(change.context_message_updates or {}) do tool_message(actions, message) end
  return state, actions
end

-- === Saved sessions ===
--
-- private_switch.lua collects the facts of a saved session in one of two ways:
-- all of them, and then the conversation they end with; or one by one, when
-- workflow results have to appear between the messages.

function M.add_saved_fact(state, body)
  local _, fact = fold_fact(state.facts, body, true)
  if fact and fact.kind == "active_selected" then state.active_conversation_id = fact.conversation_id end
end

function M.saved_conversation(state)
  state.facts.rewinds = {}
  local id, actions = state.active_conversation_id, {}
  if not id then return actions end
  action(actions, "active_changed", { conversation_id = id })
  local conversation = canonical_projection.transcript(state.facts.conversations[id])
  conversation.pending_edit = nil
  draw_conversation(state, actions, conversation)
  return actions
end

function M.replay_saved_fact(state, body)
  local folded, fact = fold_fact(state.facts, body, true)
  if not fact then return state, {} end
  if fact.kind == "active_selected" then
    local next_state, actions = M.reduce(state, conversation_protocol.active_changed { conversation_id = fact.conversation_id })
    if next_state == state then return state, actions end
    draw_conversation(next_state, actions, canonical_projection.transcript(folded), true)
    for i = #folded.turns, 1, -1 do
      if folded.turns[i].status == "open" then
        action(actions, "restore_open_boundary", { turn_id = folded.turns[i].id })
        break
      end
    end
    return next_state, actions
  end
  -- How a compaction ended is shown. That one was asked for is not.
  if fact.kind == "context_compaction_requested" then return state, {} end
  local change = canonical_projection.change(folded, fact)
  if fact.kind == "tool_exchange_started" and (change.exchange.name or "") == "" then return state, {} end
  local next_state, actions = M.reduce(state, conversation_protocol.projection_delta {
    conversation_id = fact.conversation_id, sequence = fact.sequence, change = change,
  })
  -- Diagnostic messages can advance the rewind head without a display action.
  if next_state.active_conversation_id == fact.conversation_id then
    next_state.history_head = domain.copy(folded.head)
  end
  return next_state, actions
end

return M
