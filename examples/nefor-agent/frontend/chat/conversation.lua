-- What a change of the conversation does to the screen: to the transcript, and to
-- what the state says about the turn.
--
--   conversation-manager ──> conversation_projection.lua ──> `on` here ──> transcript.lua
--     says what changed        turns that into small           carry out     change the
--                              actions                         each one      entries
--
-- A saved session goes the same way, from its rows (opening.lua).

local conversation_protocol = require("nefor.conversation_protocol")
local chat_protocol = require("nefor.chat_protocol")
local context_usage = require("nefor.context_usage")
local common = require("frontend.chat.common")
local conversation_projection = require("frontend.chat.conversation_projection")
local Entry = require("frontend.chat.entry")
local transcript = require("frontend.chat.transcript")
local queued_input = require("frontend.chat.queued_input")
local inspector_state = require("frontend.chat.inspector_state")
local prompt = require("frontend.chat.prompt")
local toasts = require("frontend.chat.toasts")
local raw_selector = require("frontend.chat.raw_selector")
local retry_notice = require("frontend.retry_notice")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = {}

-- One function for each action of conversation_projection.lua. `restoring` is set
-- while the rows of a saved session are read one by one.
local on = {}

-- === Which conversation is shown ===

-- What was sent but not recorded yet, and compactions still running, stay when
-- the conversation they belong to appears.
local function unrecorded_entries(state)
  local kept = {}
  for _, entry in ipairs(state.entries) do
    local sent = entry.local_id and (entry.local_id == state.sent_entry_id or entry.local_id == state.queued_entry_id)
    if sent or (entry.kind == "compaction" and entry.status == "pending") then kept[#kept + 1] = entry end
  end
  return kept
end

function on.active_changed(state, action)
  return shallow_merge(state, {
    conversation_id = action.conversation_id,
    current_context_tokens = NIL_SENTINEL,
    entries = unrecorded_entries(state),
    in_flight = NIL_SENTINEL,
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
    raw_selector = raw_selector.initial(),
    raw_tool_id = NIL_SENTINEL,
    rewind_request = NIL_SENTINEL,
    rewind_notice = NIL_SENTINEL,
  })
end

-- The actions that follow draw the whole conversation again.
function on.snapshot_reset(state)
  return shallow_merge(transcript.flush_graph_results(transcript.close_lead_unit(state)), {
    entries = {},
    current_context_tokens = NIL_SENTINEL,
    raw_selector = raw_selector.initial(),
    raw_tool_id = NIL_SENTINEL,
  })
end

function on.rewind_restored(state, action)
  return shallow_merge(state, {
    input_value = action.pending_edit.text or "",
    rewind_request = NIL_SENTINEL,
    rewind_notice = "Rewound to before this prompt — edit and send to continue",
    awaiting_answer = false,
    in_flight = NIL_SENTINEL,
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
    queued_entry_id = NIL_SENTINEL,
    sent_entry_id = NIL_SENTINEL,
  })
end

-- The edited prompt was sent.
function on.rewind_cleared(state)
  return shallow_merge(state, {
    input_value = "",
    rewind_notice = NIL_SENTINEL,
    rewind_request = NIL_SENTINEL,
  })
end

-- === How much of its context the model uses ===

local function measures_shown_model(state, usage)
  return usage.provider == state.provider and (usage.model == nil or usage.model == state.model)
end

function on.response_usage_updated(state, action)
  local usage = action.response_usage or {}
  if not measures_shown_model(state, usage) then return state end
  return shallow_merge(state, {
    current_context_tokens = context_usage.total(usage.latest_response_usage) or NIL_SENTINEL,
  })
end

function on.response_usage_restored(state, action)
  local usage = action.response_usage or {}
  local tokens = measures_shown_model(state, usage) and context_usage.total(usage.latest_response_usage)
  return shallow_merge(state, { current_context_tokens = tokens or NIL_SENTINEL })
end

-- === Messages and tool calls ===

-- A message of the person's. Usually it is already on screen, put there when
-- it was sent.
function on.message(state, action)
  if action.text == "" then return state end
  local reconciled, matched = queued_input.reconcile_echo(
    state, action.submission_ids, action.message_id, action.turn_id)
  if matched then return reconciled end
  return transcript.push_entry(state,
    Entry.bind_canonical(Entry.user(action.text), action.message_id, action.turn_id))
end

function on.text_delta(state, action)
  return transcript.append_assistant_delta(state, action.text, action.message_id, action.turn_id)
end

function on.reasoning_delta(state, action)
  return transcript.append_reasoning_delta(state, action.text, action.message_id, action.turn_id)
end

function on.assistant_completed(state, action)
  local terminal = action.terminal or {}
  state = transcript.finalize_assistant(state, action.text, terminal.model, terminal.duration_ms,
    action.message_id, action.turn_id)
  if type(terminal.usage) == "table" then
    state = transcript.attach_latest_assistant_stats(state,
      terminal.usage.output_tokens or terminal.usage.completion_tokens, terminal.duration_ms)
  end
  local tokens = context_usage.total(terminal.latest_response_usage)
  if tokens and measures_shown_model(state, terminal) then
    state = shallow_merge(state, { current_context_tokens = tokens })
  end
  return state
end

-- What streamed for this message is taken back. The turn may end without any
-- answer, which must then not get an empty one.
function on.message_discarded(state, action)
  return shallow_merge(transcript.discard_message(state, action.message_id), { turn_discarded_assistant = true })
end

-- While a saved session is read back, a tool call the message made can still
-- find its result in a later row, so it stays open.
function on.message_interrupted(state, _action, restoring)
  return transcript.close_lead_unit(state, restoring)
end

function on.tool_started(state, action)
  state = transcript.upsert_tool_call(state, action.exchange_id, action.name, action.arguments,
    state.tool_displays[action.name], action.turn_id)
  return prompt.refresh_completion(state)
end

function on.tool_completed(state, action)
  state = transcript.attach_tool_end(state, action.exchange_id, action.output, action.error == true,
    action.completion_delivery)
  return prompt.refresh_completion(transcript.flush_graph_results_if_stable(state))
end

-- === The turn ===

-- A saved session can end in the middle of a turn. Find where it began.
function on.restore_open_boundary(state, action)
  local first = #state.entries + 1
  for index, entry in ipairs(state.entries) do
    if entry.turn_id == action.turn_id then first = index; break end
  end
  return shallow_merge(state, { active_turn_id = action.turn_id, active_turn_entry_start = first })
end

function on.turn_started(state, action)
  if state.active_turn_id == action.turn_id then return shallow_merge(state, { awaiting_answer = true }) end
  return shallow_merge(state, {
    active_turn_id = action.turn_id,
    active_turn_entry_start = #state.entries + 1,
    awaiting_answer = true,
    turn_discarded_assistant = NIL_SENTINEL,
  })
end

function on.retry_started(state, action, restoring)
  if restoring then return state end
  local retry = action.retry
  local provenance = retry.provenance or {}
  return toasts.add(state, {
    -- The provider's own report of this retry may be on screen already.
    id = provenance.request_id or retry.id,
    turn_id = action.turn_id,
    level = "warn",
    text = retry_notice.text(retry.reason, provenance),
    ttl_ms = retry_notice.ttl_ms(provenance),
  })
end

local function display_value(value)
  if type(value) == "string" then return value end
  if value == nil then return "" end
  return nefor.json.encode(value) or tostring(value)
end

local function interrupted_entry(terminal)
  return Entry.system(display_value(terminal.reason or "interrupted"))
end

local function failed_entry(message)
  return Entry.error("Conversation failed", display_value(message or "The conversation failed."), true)
end

function on.turn_restored(state, action)
  local terminal = action.terminal or {}
  state = transcript.attach_turn_terminal(state, action.turn_id, terminal)
  if action.status == "interrupted" then return transcript.push_entry(state, interrupted_entry(terminal)) end
  if action.status == "failed" then return transcript.push_entry(state, failed_entry(terminal.error or terminal.message)) end
  return state
end

-- Put the turn's model and time under its last answer. A turn that never
-- answered gets an empty answer to carry them, unless its answer was taken back:
-- the reason that follows says enough.
local function settle_answer(state, terminal)
  terminal = terminal or {}
  local first = state.active_turn_entry_start or #state.entries + 1
  local function answered(entries)
    for index = first, #entries do
      if entries[index].role == "assistant" then return true end
    end
    return false
  end
  local measured = terminal.model ~= nil or terminal.duration_ms ~= nil
  if state.in_flight or (measured and not answered(state.entries) and not state.turn_discarded_assistant) then
    state = transcript.finalize_assistant(state, nil, terminal.model, terminal.duration_ms)
  end
  if answered(state.entries) then state = transcript.attach_latest_assistant_terminal(state, terminal) end
  return transcript.close_lead_unit(state)
end

local function end_turn(state, action)
  state = toasts.drop(state, "turn_id", action.turn_id)
  return shallow_merge(settle_answer(state, action.terminal), {
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
    turn_discarded_assistant = NIL_SENTINEL,
  })
end

function on.turn_completed(state, action)
  local model = (action.terminal or {}).model
  return transcript.flush_graph_results_if_stable(
    shallow_merge(end_turn(state, action), { last_turn_model = model }))
end

-- End a turn that gave no answer, and say why.
local function end_turn_with(state, action, entry)
  return transcript.push_entry(transcript.flush_graph_results(end_turn(state, action)), entry)
end

function on.turn_interrupted(state, action)
  return end_turn_with(state, action, interrupted_entry(action.terminal or {}))
end

function on.turn_failed(state, action)
  local terminal = action.terminal or {}
  return end_turn_with(state, action, failed_entry(terminal.error or terminal.message))
end

-- === Compactions ===

-- The compaction still shown as running that `is_it` accepts, and its place.
local function pending_compaction(state, is_it)
  for index, entry in ipairs(state.entries) do
    if entry.kind == "compaction" and entry.status == "pending" and is_it(entry) then return index, entry end
  end
end

-- An entry from /compact shows no request until the conversation records one.
local function of_request(request_id)
  return function(entry) return entry.request_id == nil or entry.request_id == request_id end
end

local function compaction_started(state, compaction)
  local request = { request_id = compaction.request_id }
  local index, entry = pending_compaction(state, of_request(compaction.request_id))
  if not index then return transcript.push_entry(state, Entry.compaction("pending", request)) end
  if entry.request_id == compaction.request_id then return state end
  return transcript.replace_entry(state, index, Entry.compaction("pending", request, entry.submission_id))
end

local function compaction_ended(state, compaction, status)
  -- A retry notice carries the compaction's id and ends with it.
  state = toasts.drop(state, "id", compaction.request_id)
  local index, entry = pending_compaction(state, of_request(compaction.request_id))
  if not index then return transcript.push_entry(state, Entry.compaction(status, compaction)) end
  return transcript.replace_entry(state, index, Entry.compaction(status, compaction, entry.submission_id))
end

function on.compaction_pending(state, action)
  return compaction_started(state, action.compaction)
end

function on.compaction_completed(state, action)
  return shallow_merge(compaction_ended(state, action.compaction, "complete"), {
    current_context_tokens = NIL_SENTINEL,
  })
end

function on.compaction_failed(state, action)
  local failure = action.compaction.error
  local interrupted = type(failure) == "table" and failure.code == "compaction_interrupted"
  return compaction_ended(state, action.compaction, interrupted and "interrupted" or "failed")
end

-- The lead loop refused a /compact before any conversation recorded it, so
-- only the submission id tells which entry it was.
function M.compaction_rejected(msg, state)
  local index, entry = pending_compaction(state, function(pending)
    return msg.submission_id ~= nil and pending.submission_id == msg.submission_id
  end)
  if not index then return state, {} end
  return transcript.replace_entry(state, index, Entry.compaction("failed", {
    provider = msg.provider,
    model = msg.model,
    trigger = msg.trigger or entry.trigger,
    error = msg.message,
  }, entry.submission_id)), {}
end

-- === Every change ===

local function carry_out(state, projection_state, actions, restoring)
  state = shallow_merge(state, { conversation_projection = projection_state })
  for _, action in ipairs(actions) do
    state = on[action.kind](state, action, restoring)
  end
  return state
end

-- A message of conversation-manager.
function M.handle_event(msg, state)
  if msg.kind == conversation_protocol.fact_recorded.kind then
    state = inspector_state.record_call(state, msg.event)
  end
  local projection_state, actions = conversation_projection.reduce(
    state.conversation_projection, msg)
  return carry_out(state, projection_state, actions), {}
end

function M.rewind_rejected(msg, state)
  if not state.rewind_request or msg.request_id ~= state.rewind_request.request_id then return state, {} end
  return shallow_merge(state, {
    rewind_request = NIL_SENTINEL,
    rewind_notice = NIL_SENTINEL,
    popup = {
      variant = "warning",
      title = "Rewind unavailable",
      body = msg.message or (msg.code == "stale_rewind_target"
          and "The conversation changed before this rewind could be applied."
        or "The selected prompt can no longer be rewound."),
    },
  }), {}
end

-- === Saved sessions ===

-- A saved session is shown at once (opening.lua), in one of two ways: the
-- conversation it ended with, or its rows one by one with workflow results
-- between them.
function M.show_saved(state, projection_state)
  return carry_out(state, projection_state, conversation_projection.saved_conversation(projection_state))
end

-- One row of a saved session, on a state of its own: nothing shows yet.
function M.replay_saved_row(state, msg)
  if msg.kind == chat_protocol.graph_result_appended.kind then
    return transcript.append_graph_result(state, Entry.graph_result(msg))
  end
  local projection_state, actions = conversation_projection.replay_saved_fact(state.conversation_projection, msg)
  return carry_out(state, projection_state, actions, true)
end

-- Show what the replayed rows add up to. They can end in the middle of a turn,
-- which is not made active again.
function M.show_replayed_rows(state, staged)
  staged = transcript.flush_graph_results(staged)
  local entries = {}
  for i, entry in ipairs(staged.entries) do
    if entry.reasoning and entry.reasoning.streaming then entry = Entry.finalize_reasoning(entry) end
    if entry.kind == "tool_call" and entry.output == nil then entry = Entry.mark_historical_unsettled(entry) end
    entries[i] = entry.streaming and Entry.finalize(entry) or entry
  end
  return shallow_merge(state, {
    entries = entries,
    conversation_id = staged.conversation_id or NIL_SENTINEL,
    conversation_projection = staged.conversation_projection,
    raw_selector = staged.raw_selector,
    current_context_tokens = staged.current_context_tokens or NIL_SENTINEL,
    awaiting_answer = false, in_flight = NIL_SENTINEL, active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL, turn_started_at = NIL_SENTINEL,
  })
end

return M
