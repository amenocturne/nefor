-- What a conversation is, and what each fact changes in it.
--
-- A conversation is the sum of its facts: "a message started", "a piece of text came",
-- "a tool returned". conversation-manager numbers them, everybody hears them, and the
-- session file keeps them. `fold` adds one. The manager, each provider and the chat add
-- up the same facts, so each has the same conversation without asking the others.
--
--   id
--   last_sequence      the number of the last fact; whoever waits for a fact calls it
--                      the watermark
--   provenance         who talks: `surface` is "lead" for the conversation of the
--                      session, and `provider`, `model`, `reasoning_effort`
--   messages           every message in the order they started, also those that a
--                      rewind left; and by id in `message_by_id`
--   head               the last message. A message follows the one that was at the head
--                      when it started (`parent`), so a rewind only moves the head, and
--                      what comes next starts a branch of its own. "" is the place
--                      before the first message
--   branch             the ids of the messages up to the head, as a set
--   pending_edit       after a rewind, until the next prompt: the text to edit
--   exchanges          the calls of tools; and in `exchange_by_id` and
--                      `exchange_by_tool_call_id`
--   turns              a turn is a prompt with all that the agent does about it; and in
--                      `turn_by_id`
--   usages             how full the model's context was, as providers counted, and where
--                      a compaction emptied it
--   compactions        each time a part was replaced by a checkpoint (see "Keeping within
--                      the model's context" below); and in `compaction_by_id`
--   notice_by_id, notice_facts   what the model was told of its context
--
-- A message has an `id`, a `role` and `chunks`, the pieces it came in: { kind, data } with
-- `kind` text, reasoning, structured (a value) or native (the provider's own). Its
-- `status` is open, completed or interrupted. `exchange_ids` are the calls it makes; a
-- message of the role tool answers one, `tool_exchange_id`.
--
-- An exchange is a call and its result. Its `status` is call_open while the model writes
-- the call, call_completed, and then result or error.

local json_data = require("nefor.json_copy")
local chat_text = require("nefor.chat_text")
local context_usage = require("nefor.context_usage")
local policy = require("nefor.compaction_policy")

local M = {}

local copy = json_data.copy
M.copy = copy

local function equal(a, b, seen)
  if type(a) ~= type(b) then return false end
  if type(a) ~= "table" then return a == b end
  seen = seen or {}
  if seen[a] == b then return true end
  seen[a] = b
  for key, value in pairs(a) do if not equal(value, b[key], seen) then return false end end
  for key in pairs(b) do if a[key] == nil then return false end end
  return true
end
M.equal = equal

-- A fact that can't be added: nothing, and why.
local function err(code, context)
  return nil, { code = code, context = context or {} }
end
M.error = err

local function nonempty(value)
  return type(value) == "string" and value ~= ""
end

-- What a fact changes, by its kind. A handler either returns the conversation, or
-- refuses the fact before it has changed anything.
local handlers = {}

-- Facts that change nothing here. The chat shows a retry, and the manager remembers
-- which conversation is the active one. Older sessions have the arguments of a call twice;
-- tool_call_completed brings them.
local function unchanged(c) return c end
handlers.active_selected = unchanged
handlers.retry_started = unchanged
handlers.tool_call_fragment_appended = unchanged

function handlers.created(_, event)
  return {
    id = event.conversation_id, last_sequence = 0, provenance = copy(event.provenance or {}),
    messages = {}, message_by_id = {}, head = "", branch = { [""] = true }, pending_edit = nil,
    exchanges = {}, exchange_by_id = {}, exchange_by_tool_call_id = {},
    turns = {}, turn_by_id = {},
    usages = {}, compactions = {}, compaction_by_id = {},
    notice_facts = {}, notice_by_id = {}, initial_epoch_id = event.event_id,
  }
end

-- The person chose another model.
function handlers.provenance_updated(c, event)
  for key, value in pairs(event.provenance) do c.provenance[key] = copy(value) end
  return c
end

-- === Turns ===

local function open_turn(c, id)
  local turn = c.turn_by_id[id]
  if turn.status ~= "open" then return err("turn_not_open", { turn_id = id, status = turn.status }) end
  return turn
end

function handlers.turn_started(c, event)
  if c.turn_by_id[event.turn_id] then return err("turn_id_conflict", { turn_id = event.turn_id }) end
  local turn = { id = event.turn_id, status = "open", provenance = copy(event.provenance or {}) }
  c.turns[#c.turns + 1], c.turn_by_id[turn.id] = turn, turn
  return c
end

-- The person switched models in the middle of the turn.
function handlers.generation_pair_selected(c, event)
  local turn, refused = open_turn(c, event.turn_id)
  if not turn then return nil, refused end
  turn.generation_pair = { provider = event.provider, model = event.model }
  return c
end

local function finish_turn(status)
  return function(c, event)
    local turn, refused = open_turn(c, event.turn_id)
    if not turn then return nil, refused end
    turn.status, turn.terminal = status, event.detail or {}
    return c
  end
end
handlers.turn_completed = finish_turn("completed")
handlers.turn_failed = finish_turn("failed")
handlers.turn_interrupted = finish_turn("interrupted")

-- === Messages ===

local roles = { system = true, user = true, assistant = true, tool = true }
local chunk_kinds = { text = true, reasoning = true, structured = true, native = true }

local function add_message(c, message)
  message.parent = c.head
  c.messages[#c.messages + 1], c.message_by_id[message.id] = message, message
  c.head = message.id
  c.branch[message.id] = true
end

local function open_message(c, id)
  local message = c.message_by_id[id]
  if not message then return err("message_not_found", { message_id = id }) end
  if message.status ~= "open" then return err("message_not_open", { message_id = id, status = message.status }) end
  return message
end

-- `visibility` says who reads a message: "transcript" everybody, "diagnostic" only the
-- model (an answer it had to correct, and what it was told about that), and "discarded"
-- nobody (an attempt that the provider gave up). It can turn out at the end of a message.
function handlers.message_started(c, event)
  local id = event.message_id
  if c.message_by_id[id] then return err("message_id_conflict", { message_id = id }) end
  if not roles[event.role] then return err("invalid_role", { message_id = id, role = event.role }) end
  local call = event.role == "tool" and c.exchange_by_tool_call_id[event.tool_call_id]
  if event.role == "tool" and not call then
    return err("tool_call_not_found", { message_id = id, tool_call_id = event.tool_call_id })
  end
  if event.turn_id then
    local turn, refused = open_turn(c, event.turn_id)
    if not turn then return nil, refused end
  end
  add_message(c, {
    id = id, role = event.role, status = "open", visibility = event.visibility or "transcript",
    turn_id = event.turn_id, chunks = {}, exchange_ids = {},
    tool_call_id = event.tool_call_id, tool_name = call and call.tool_name or nil,
    tool_exchange_id = call and call.id or nil,
    -- Of a prompt: what the person typed, if the model gets something else; whether it
    -- is a prompt at all, or the result of a workflow; and the ids that the chat and the
    -- lead loop know it by.
    authored_prompt = event.authored_prompt, input_cause = event.input_cause,
    submission_ids = event.submission_ids or {}, delivery_id = event.delivery_id,
  })
  if event.role == "user" and c.message_by_id[id].visibility == "transcript" then c.pending_edit = nil end
  return c
end

function handlers.content_chunk_appended(c, event)
  local message, refused = open_message(c, event.message_id)
  if not message then return nil, refused end
  if not chunk_kinds[event.chunk.kind] then
    return err("invalid_content_chunk", { message_id = event.message_id, chunk_kind = event.chunk.kind })
  end
  message.chunks[#message.chunks + 1] = event.chunk
  return c
end

local function add_usage(c, message, event)
  local completion = event.completion or {}
  message.terminal = {
    model = event.model, provider = event.provider or completion.provider,
    duration_ms = event.duration_ms, usage = event.usage, finish_reason = event.finish_reason,
    latest_response_usage = event.latest_response_usage or completion.latest_response_usage,
  }
  local measured = context_usage.measurement(message.terminal.latest_response_usage)
  if not measured or message.visibility == "discarded" then return end
  local turn = c.turn_by_id[message.turn_id]
  c.usages[#c.usages + 1] = { history_id = message.id, model = event.model, latest_response_usage = measured,
    provider = message.terminal.provider or turn and turn.provenance.provider or c.provenance.provider }
end

function handlers.message_completed(c, event)
  local message, refused = open_message(c, event.message_id)
  if not message then return nil, refused end
  message.status, message.visibility = "completed", event.visibility or message.visibility
  -- What the provider wants to get back with this message.
  message.provider_context = event.provider_context
  add_usage(c, message, event)
  return c
end

function handlers.message_interrupted(c, event)
  local message, refused = open_message(c, event.message_id)
  if not message then return nil, refused end
  message.status, message.visibility = "interrupted", event.visibility or message.visibility
  return c
end

-- === Tool calls ===

local function waiting_call(c, id, status)
  local call = c.exchange_by_id[id]
  if not call then return err("exchange_not_found", { exchange_id = id }) end
  if call.status ~= status then return err("tool_exchange_not_waiting", { exchange_id = id, status = call.status }) end
  return call
end

function handlers.tool_exchange_started(c, event)
  local id = event.exchange_id
  if c.exchange_by_id[id] then return err("exchange_id_conflict", { exchange_id = id }) end
  local message, refused = open_message(c, event.message_id)
  if not message then return nil, refused end
  local call = { id = id, message_id = message.id, tool_call_id = event.tool_call_id, tool_name = event.tool_name,
    status = "call_open" }
  c.exchanges[#c.exchanges + 1], c.exchange_by_id[id] = call, call
  message.exchange_ids[#message.exchange_ids + 1] = id
  return c
end

function handlers.tool_call_completed(c, event)
  local call, refused = waiting_call(c, event.exchange_id, "call_open")
  if not call then return nil, refused end
  local call_id = event.call.id or call.tool_call_id
  -- An attempt that was thrown away gives the ids of its calls back.
  local other = c.exchange_by_tool_call_id[call_id]
  if other and c.message_by_id[other.message_id].visibility ~= "discarded" then
    return err("tool_call_id_conflict", { exchange_id = call.id, tool_call_id = call_id })
  end
  call.status, call.tool_call_id = "call_completed", call_id
  call.tool_name, call.arguments = event.call.name or call.tool_name, event.call.arguments
  c.exchange_by_tool_call_id[call_id] = call
  return c
end

-- What is recorded of a result, besides itself. An `error` is the text of what went
-- wrong; the model reads it with "[tool error] " before it if `error_format` is prefixed,
-- as it is if that is verbatim, and otherwise it reads `error_content`.
--
-- The results of one answer share the room that a request has (`allocation` is
-- "continuation" for those), so a long one is cut. The conversation keeps its two ends,
-- with its `original_size` in bytes, and where the model can read all of it: in
-- `output_path` what the tool saved itself, in `full_tool_output_path` what nefor saved.
-- `context_budget` is the room it got, if that was decided when it was recorded.
local result_fields = { "error_format", "error_content", "allocation", "original_size", "output_path",
  "full_tool_output_path", "context_budget", "completion_delivery" }

local function settle(c, event, field)
  local call, refused = waiting_call(c, event.exchange_id, "call_completed")
  if not call then return nil, refused end
  call.status, call[field] = field, event[field]
  for _, name in ipairs(result_fields) do call[name] = event[name] end
  return c
end
function handlers.tool_result_recorded(c, event) return settle(c, event, "result") end
function handlers.tool_error_recorded(c, event) return settle(c, event, "error") end

-- === Going back to an earlier prompt ===

function M.pending_compaction(c)
  local last = c.compactions[#c.compactions]
  return last and last.status == "pending" and last or nil
end

function handlers.rewind_committed(c, event)
  local pending = M.pending_compaction(c)
  if pending then return err("compaction_pending", { request_id = pending.request_id }) end
  for _, turn in ipairs(c.turns) do
    if turn.status == "open" then return err("rewind_while_active", { turn_id = turn.id }) end
  end
  if event.expected_head ~= c.head then
    return err("stale_rewind_target", { expected_head = event.expected_head, actual_head = c.head })
  end
  local target = c.message_by_id[event.target_history_id]
  local prompt = target and chat_text.text(target)
  if not prompt or target.visibility ~= "transcript" or target.status ~= "completed" or not c.branch[target.id] then
    return err("invalid_rewind_target", { target_history_id = event.target_history_id })
  end
  c.head, c.branch = target.parent, { [""] = true }
  local id = c.head
  while id ~= "" do
    c.branch[id] = true
    id = c.message_by_id[id].parent
  end
  c.pending_edit = { source_history_id = target.id, text = prompt }
  return c
end

-- Sessions saved before a position was the id of a message have the list of turns taken
-- from the start: { 1, 2 } is the second message that followed the first. The order of
-- the facts already says where a message started.
function M.read_positions(c, event)
  if event.kind == "message_started" then event.history_id = nil end
  local following
  for _, field in ipairs { "history_id", "target_history_id", "expected_head" } do
    if type(event[field]) == "table" then
      if not following then
        following = {}
        for _, message in ipairs(c.messages) do
          local siblings = following[message.parent] or {}
          following[message.parent], siblings[#siblings + 1] = siblings, message.id
        end
      end
      local at = ""
      for _, turn in ipairs(event[field]) do at = (following[at] or {})[turn] end
      event[field] = at
    end
  end
end

-- === Keeping within the model's context ===
--
-- When a conversation gets too long, the provider makes a checkpoint of its first
-- messages, and from then on the model reads that in their place. That is a compaction.
-- Before that the model gets a notice, so that it can ask for one when it suits it
-- (nodes/turn/compaction.lua of the example agent decides when). A notice counts as read
-- when a request had it in its context ("included") and got an answer ("delivered").
--
-- All of this belongs to one model, to the place in the conversation where it happened,
-- and to an epoch: the time from one checkpoint to the next. An epoch has the id of its
-- compaction, and the first one that of the fact that created the conversation.

function handlers.response_usage_recorded(c, event)
  local measured = context_usage.measurement(event.latest_response_usage)
  if not measured then return err("invalid_response_usage") end
  c.usages[#c.usages + 1] = { history_id = c.head, provider = event.provider, model = event.model,
    latest_response_usage = measured }
  return c
end

local function current_epoch(c)
  for i = #c.compactions, 1, -1 do
    local op = c.compactions[i]
    if op.status == "completed" and c.branch[op.history_id] then return op.request_id end
  end
  return c.initial_epoch_id
end

-- What a model was told of its context, as nefor.compaction_policy reads it. A notice
-- that a rewind has left doesn't count.
function M.policy_state(c, provider, model)
  local state = { epoch_id = current_epoch(c), notices = {} }
  for _, fact in ipairs(c.notice_facts) do
    if c.branch[fact.history_id] and fact.provider == provider and fact.model == model then
      local here = copy(fact)
      here.history_id = c.head
      state = policy.reduce(state, here)
    end
  end
  return state
end

-- Whether the fact is about the model that the conversation is with.
local function pair_matches(c, event)
  local turn = c.turn_by_id[event.turn_id]
  local pair = turn and turn.generation_pair
  if pair then return pair.provider == event.provider and pair.model == event.model end
  local provenance = turn and turn.provenance or c.provenance
  local provider = provenance.provider or c.provenance.provider
  local model = provenance.model or c.provenance.model
  return (provider == nil or provider == event.provider) and (model == nil or model == event.model)
end

local function finite(value)
  return type(value) == "number" and value == value and value ~= math.huge and value ~= -math.huge
end

function handlers.context_notice_appended(c, event)
  if event.epoch_id ~= current_epoch(c) or not pair_matches(c, event) or event.history_id ~= c.head then
    return err("stale_notice_binding")
  end
  if event.expected_watermark ~= c.last_sequence then return err("stale_context_watermark") end
  add_message(c, { id = event.message_id, role = "system", status = "completed", visibility = "diagnostic",
    chunks = { { kind = "text", data = event.text } }, exchange_ids = {}, submission_ids = {} })
  local notice = copy(event)
  notice.text, notice.history_id, notice.request_ids = nil, event.message_id, {}
  c.notice_by_id[event.notice_id] = notice
  c.notice_facts[#c.notice_facts + 1] = copy(notice)
  return c
end

local function notice_evidence(c, event, delivered)
  local notice = c.notice_by_id[event.notice_id]
  if not notice or event.epoch_id ~= current_epoch(c) or notice.epoch_id ~= event.epoch_id
      or notice.provider ~= event.provider or notice.model ~= event.model
      or not pair_matches(c, event)
      or not c.branch[notice.history_id]
      or not c.branch[event.history_id]
      or (not delivered and event.history_id ~= c.head) then return err("stale_notice_binding") end
  if not nonempty(event.request_id) then return err("invalid_request_id") end
  if not finite(event.context_watermark) or event.context_watermark % 1 ~= 0
      or event.context_watermark < notice.sequence or event.context_watermark > c.last_sequence then
    return err("invalid_context_watermark")
  end
  local inclusion = (notice.inclusions or {})[event.request_id]
  if delivered then
    if not inclusion or inclusion.context_watermark ~= event.context_watermark
        or inclusion.history_id ~= event.history_id then return err("notice_request_mismatch") end
    if notice.delivered then return err("notice_already_delivered") end
    notice.delivered = true
  else
    if inclusion then return err("notice_request_conflict") end
    if event.context_watermark ~= c.last_sequence then return err("stale_context_watermark") end
    notice.inclusions = notice.inclusions or {}
    notice.inclusions[event.request_id] = copy(event)
    notice.request_ids[#notice.request_ids + 1] = event.request_id
  end
  local recorded = copy(event)
  recorded.milestone_percent = notice.milestone_percent
  recorded.message_id = notice.message_id
  recorded.request_ids = copy(notice.request_ids)
  c.notice_facts[#c.notice_facts + 1] = recorded
  return c
end
handlers.context_notice_included = function(c, e) return notice_evidence(c, e, false) end
handlers.context_notice_delivered = function(c, e) return notice_evidence(c, e, true) end

-- What the model can read: messages that have ended, on this branch.
function M.context_messages(c)
  local out = {}
  for _, message in ipairs(c.messages) do
    if message.status ~= "open" and message.visibility ~= "discarded" and c.branch[message.id] then
      out[#out + 1] = message
    end
  end
  return out
end

-- How many of the first `limit` messages a compaction can replace: a call stays together
-- with its result.
function M.safe_history_cutoff(messages, limit)
  local unanswered, safe = {}, 0
  for i = 1, math.min(limit, #messages) do
    local message = messages[i]
    for _, id in ipairs(message.exchange_ids) do unanswered[id] = true end
    if message.tool_exchange_id then unanswered[message.tool_exchange_id] = nil end
    if next(unanswered) == nil then safe = i end
  end
  return safe
end

function handlers.context_compaction_requested(c, event)
  if c.compaction_by_id[event.request_id] then return err("compaction_request_conflict") end
  local pending = M.pending_compaction(c)
  if pending then return err("compaction_pending", { request_id = pending.request_id }) end
  if event.epoch_id ~= current_epoch(c) or event.history_id ~= c.head or not pair_matches(c, event) then
    return err("stale_compaction_binding")
  end
  if event.context_watermark ~= c.last_sequence then return err("stale_context_watermark") end
  local cutoff = event.history_cutoff
  if M.safe_history_cutoff(M.context_messages(c), cutoff) ~= cutoff then return err("unsafe_history_cutoff") end
  local op = { request_id = event.request_id, conversation_id = c.id, status = "pending", provider = event.provider, model = event.model,
    history_id = c.head, history_cutoff = cutoff, epoch_id = event.epoch_id, trigger = event.trigger }
  c.compactions[#c.compactions + 1], c.compaction_by_id[op.request_id] = op, op
  return c
end

local function finish_compaction(status, field)
  return function(c, event)
    local op = c.compaction_by_id[event.request_id]
    if not op or op.status ~= "pending" then return err("compaction_request_not_pending") end
    op.status, op[field] = status, event[field]
    if status == "completed" then c.usages[#c.usages + 1] = { history_id = op.history_id, compacted = true } end
    return c
  end
end
handlers.context_compaction_completed = finish_compaction("completed", "checkpoint")
handlers.context_compaction_failed = finish_compaction("failed", "error")

-- === One fact ===

-- Returns the conversation with this fact in it, or nil and why it can't be. The fact
-- becomes a part of the conversation, so it may not change afterwards.
function M.fold(conversation, event)
  local kind, id = event.kind, event.conversation_id
  if not handlers[kind] then return err("unknown_event_kind", { kind = kind }) end
  local expected = conversation and conversation.last_sequence + 1 or 1
  if event.sequence ~= expected then
    return err("noncontiguous_sequence", { conversation_id = id, expected = expected, actual = event.sequence })
  end
  if conversation then
    if kind == "created" then return err("created_more_than_once", { conversation_id = id }) end
    if event.turn_id and kind ~= "turn_started" and not conversation.turn_by_id[event.turn_id] then
      return err("turn_not_found", { turn_id = event.turn_id })
    end
    M.read_positions(conversation, event)
  elseif kind ~= "created" then
    return err("conversation_not_found", { conversation_id = id, kind = kind })
  end
  local folded, refused = handlers[kind](conversation, event)
  if not folded then return nil, refused end
  folded.last_sequence = event.sequence
  return folded
end

return M
