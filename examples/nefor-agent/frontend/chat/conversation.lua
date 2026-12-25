-- What a change of the conversation does to the screen: to the transcript, and to what the
-- state says about the turn.
--
--   conversation-manager ──> conversations.lua ──> `on` here ──> transcript.lua
--     says each fact it        keeps them, and        carries out   changes the
--     recorded                 says what they do      each action   entries
--
-- A saved session goes the same way, from its rows (opening.lua).
local chat_protocol = require("nefor.chat_protocol")
local context_usage = require("nefor.context_usage")
local common = require("frontend.chat.common")
local conversations = require("frontend.chat.conversations")
local Entry = require("frontend.chat.entry")
local prompt = require("frontend.chat.prompt")
local queued_input = require("frontend.chat.queued_input")
local toasts = require("frontend.chat.toasts")
local transcript = require("frontend.chat.transcript")
local retry_notice = require("frontend.retry_notice")
local with = common.with
local NONE = common.NONE

local M = {}

-- One function for each action of conversations.lua. `restoring` is set while the
-- rows of a saved session are read one by one.
local on = {}

-- === Which conversation is shown ===

-- What was sent but not recorded yet, and compactions still running, stay when the
-- conversation they belong to appears.
local function belongs_to_next(entry)
  return entry.unrecorded or entry.kind == "compaction" and entry.status == "pending"
end

function on.active_changed(state)
  local kept = {}
  for _, entry in ipairs(state.entries) do
    if belongs_to_next(entry) then kept[#kept + 1] = entry end
  end
  return with(state, {
    entries = kept,
    in_flight = NONE,
    active_turn_id = NONE,
    current_context_tokens = NONE,
    raw_tool_id = NONE,
    rewind_request_id = NONE,
    rewind_notice = NONE,
  })
end

-- The actions that follow draw the whole conversation again.
function on.snapshot_reset(state)
  return with(transcript.stop_running(state), {
    entries = {},
    held_graph_results = {},
    current_context_tokens = NONE,
    raw_tool_id = NONE,
  })
end

function on.rewind_restored(state, action)
  return with(state, {
    input_value = action.pending_edit.text or "",
    rewind_request_id = NONE,
    rewind_notice = "Rewound to before this prompt — edit and send to continue",
    awaiting_answer = false,
    in_flight = NONE,
    active_turn_id = NONE,
  })
end

-- A prompt was recorded. After a rewind, that is the edited one.
function on.rewind_cleared(state)
  if not state.rewind_notice then return state end
  return with(state, { input_value = "", rewind_request_id = NONE, rewind_notice = NONE })
end

function M.rewind_rejected(msg, state)
  if msg.request_id ~= state.rewind_request_id then return state, {} end
  local reason = msg.code == "stale_rewind_target" and "The conversation changed before this rewind could be applied."
    or "The selected prompt can no longer be rewound."
  return with(state, {
    rewind_request_id = NONE,
    rewind_notice = NONE,
    popup = { variant = "warning", title = "Rewind unavailable", body = msg.message or reason },
  }), {}
end

-- === How much of its context the model uses ===

-- How much the last answer used, if it is of the model that is shown.
local function used_tokens(state, usage)
  local of_shown = usage and usage.provider == state.provider
    and (usage.model == nil or usage.model == state.model)
  return of_shown and context_usage.total(usage.latest_response_usage) or nil
end

function on.response_usage_updated(state, action)
  return with(state, { current_context_tokens = used_tokens(state, action.response_usage) })
end

function on.response_usage_restored(state, action)
  return with(state, { current_context_tokens = used_tokens(state, action.response_usage) or NONE })
end

-- === Messages and tool calls ===

-- A message of the person's. Usually it is already on screen, put there when it was sent.
function on.message(state, action)
  if action.text == "" then return state end
  local recorded = queued_input.recorded(state, action.submission_ids or {}, action.message_id, action.turn_id)
  if recorded then return recorded end
  return transcript.push(state,
    with(Entry.user(action.text), { message_id = action.message_id, turn_id = action.turn_id }))
end

function on.text_delta(state, action)
  return transcript.extend_answer(state, action.message_id, action.turn_id, function(answer)
    return { text = answer.text .. action.text }
  end)
end

function on.reasoning_delta(state, action)
  return transcript.extend_answer(state, action.message_id, action.turn_id, function(answer)
    local before = answer.reasoning and answer.reasoning.text or ""
    return { reasoning = { text = before .. action.text, streaming = true } }
  end)
end

function on.assistant_completed(state, action)
  local terminal = action.terminal or {}
  local text = action.text ~= "" and action.text or nil
  state = transcript.finish_answer(state, action.message_id, action.turn_id, with(Entry.stats(terminal), { text = text }))
  return with(state, { current_context_tokens = used_tokens(state, terminal) })
end

-- What streamed for this message is taken back, if anything did. The turn may end without any
-- answer, which must then not get an empty one.
function on.message_discarded(state, action)
  local without = transcript.discard_message(state, action.message_id)
  if without == state then return state end
  return with(without, { turn_discarded_assistant = true })
end

-- The provider asks again. Until the answer is there, the person can go on reading what came
-- of it. A saved session shows only the answer.
function on.message_broke_off(state, action, restoring)
  if restoring then return on.message_discarded(state, action) end
  return transcript.break_off(state, action.message_id)
end

-- While a saved session is read back, a tool call the message made can still find its result
-- in a later row, so it stays open.
function on.message_interrupted(state, _action, restoring)
  return transcript.stop_running(state, restoring)
end

function on.tool_started(state, action)
  return prompt.refresh_completion(transcript.show_tool_call(state, action.exchange_id, {
    name = action.name, arguments = action.arguments, turn_id = action.turn_id,
  }))
end

function on.tool_completed(state, action)
  state = transcript.finish_tool_call(state, action.exchange_id, action)
  return prompt.refresh_completion(transcript.show_held_results_if_idle(state))
end

-- === The turn ===

-- A saved session can end in the middle of a turn.
function on.turn_reopened(state, action)
  return with(state, { active_turn_id = action.turn_id })
end

function on.turn_started(state, action)
  if state.active_turn_id == action.turn_id then return with(state, { awaiting_answer = true }) end
  return with(state, { active_turn_id = action.turn_id, awaiting_answer = true, turn_discarded_assistant = NONE })
end

function on.retry_started(state, action, restoring)
  if restoring then return state end
  local provenance = action.provenance or {}
  return toasts.add(state, {
    -- The provider's own report of this retry may be on screen already.
    id = provenance.request_id or action.retry_id,
    turn_id = action.turn_id,
    level = "warn",
    text = retry_notice.text(action.reason, provenance.delay_ms),
    ttl_ms = retry_notice.ttl_ms(provenance.delay_ms),
  })
end

local function as_text(value)
  return type(value) == "string" and value or nefor.json.encode(value)
end

local function interruption(terminal)
  return Entry.system(as_text(terminal.reason or "interrupted"))
end

local function failure(terminal)
  local reason = terminal.error or terminal.message or "The conversation failed."
  return Entry.error("Conversation failed", as_text(reason), true)
end

-- Put the turn's model and time under its last answer.
local function set_stats(state, turn_id, terminal)
  local index, answer = transcript.answer_of_turn(state, turn_id)
  return index and transcript.replace(state, index, with(answer, Entry.stats(terminal))) or state
end

-- A turn of a saved session.
function on.turn_restored(state, action)
  local terminal = action.terminal or {}
  state = set_stats(state, action.turn_id, terminal)
  if action.status == "interrupted" then return transcript.push(state, interruption(terminal)) end
  if action.status == "failed" then return transcript.push(state, failure(terminal)) end
  return state
end

local function end_turn(state, turn_id, terminal)
  state = toasts.drop(state, "turn_id", turn_id)
  local stats = Entry.stats(terminal)
  -- A turn that never answered gets an empty answer to carry them, unless its answer was
  -- taken back: the reason that follows says enough.
  local needs_answer = (stats.model or stats.duration_ms) and not state.turn_discarded_assistant
    and not transcript.answer_of_turn(state, turn_id)
  if state.in_flight or needs_answer then state = transcript.finish_answer(state, nil, turn_id, stats) end
  state = transcript.stop_running(set_stats(state, turn_id, terminal))
  return with(state, { active_turn_id = NONE, turn_discarded_assistant = NONE })
end

function on.turn_completed(state, action)
  local terminal = action.terminal or {}
  state = with(end_turn(state, action.turn_id, terminal), { last_turn_model = terminal.model })
  return transcript.show_held_results_if_idle(state)
end

-- It gave no answer, so say why.
function on.turn_interrupted(state, action)
  local terminal = action.terminal or {}
  return transcript.push(transcript.show_held_results(end_turn(state, action.turn_id, terminal)), interruption(terminal))
end

function on.turn_failed(state, action)
  local terminal = action.terminal or {}
  return transcript.push(transcript.show_held_results(end_turn(state, action.turn_id, terminal)), failure(terminal))
end

-- === Compactions ===

-- The compaction still shown as running that `is_it` accepts, and its place.
local function pending_compaction(state, is_it)
  for index, entry in ipairs(state.entries) do
    if entry.kind == "compaction" and entry.status == "pending" and is_it(entry) then return index, entry end
  end
end

-- An entry from /compact shows no request until the conversation records one.
local function pending_request(state, request_id)
  return pending_compaction(state, function(entry)
    return entry.request_id == nil or entry.request_id == request_id
  end)
end

function on.compaction_pending(state, action)
  local request = { request_id = action.compaction.request_id }
  local index, entry = pending_request(state, request.request_id)
  if not index then return transcript.push(state, Entry.compaction("pending", request)) end
  if entry.request_id == request.request_id then return state end
  return transcript.replace(state, index, Entry.compaction("pending", request, entry.submission_id))
end

local function compaction_ended(state, compaction, status)
  -- A retry notice carries the compaction's id and ends with it.
  state = toasts.drop(state, "id", compaction.request_id)
  local index, entry = pending_request(state, compaction.request_id)
  if not index then return transcript.push(state, Entry.compaction(status, compaction)) end
  return transcript.replace(state, index, Entry.compaction(status, compaction, entry.submission_id))
end

function on.compaction_completed(state, action)
  return with(compaction_ended(state, action.compaction, "complete"), { current_context_tokens = NONE })
end

function on.compaction_failed(state, action)
  local reason = action.compaction.error
  local interrupted = type(reason) == "table" and reason.code == "compaction_interrupted"
  return compaction_ended(state, action.compaction, interrupted and "interrupted" or "failed")
end

-- The lead loop refused a /compact before any conversation recorded it, so only the
-- submission id tells which entry it was.
function M.compaction_rejected(msg, state)
  local index, entry = pending_compaction(state, function(pending)
    return msg.submission_id ~= nil and pending.submission_id == msg.submission_id
  end)
  if not index then return state, {} end
  return transcript.replace(state, index, Entry.compaction("failed", {
    provider = msg.provider,
    model = msg.model,
    trigger = msg.trigger or entry.trigger,
    error = msg.message,
  }, entry.submission_id)), {}
end

-- === Every change ===

local function carry_out(state, actions, restoring)
  for _, action in ipairs(actions) do state = on[action.kind](state, action, restoring) end
  return state
end

-- conversation-manager recorded a fact.
function M.recorded(msg, state)
  return carry_out(state, conversations.recorded(state.conversations, msg)), {}
end

-- === Saved sessions ===
--
-- A saved session is shown at once (opening.lua), in one of two ways: the conversation it
-- ended with, or its rows one by one with workflow results between them.

function M.show_saved(state, saved)
  state = carry_out(with(state, { conversations = saved }), conversations.saved_conversation(saved))
  return with(state, { entries = transcript.nothing_running(state.entries) })
end

-- One row of a saved session, on a state of its own: nothing shows yet.
function M.replay_saved_row(state, msg)
  if msg.kind == chat_protocol.graph_result_appended.kind then
    return transcript.add_graph_result(state, Entry.graph_result(msg))
  end
  return carry_out(state, conversations.replay_saved_fact(state.conversations, msg), true)
end

-- Show what the replayed rows add up to. They can end in the middle of a turn, which is not
-- made active again.
function M.show_replayed_rows(state, staged)
  staged = transcript.show_held_results(staged)
  return with(state, {
    entries = transcript.nothing_running(staged.entries),
    conversations = staged.conversations,
    current_context_tokens = staged.current_context_tokens or NONE,
    awaiting_answer = false,
    in_flight = NONE,
    active_turn_id = NONE,
    turn_started_at = NONE,
  })
end

return M
