-- What the person sent and the conversation has not recorded yet.
--
-- A prompt shows at once, as an entry of the screen's own. When the
-- conversation records it, that entry becomes the recorded message. What is
-- sent while the lead works waits together in one queued entry, drawn above the
-- input, until the lead takes some or all of it:
--
--   sent while idle ──────────────────────> sent entry ── recorded ──> message
--   sent while busy ──> queued entry ── taken ──┘
--
-- The state holds the two by their `local_id`: `pending_user_echo_id` is the
-- sent entry, with the ids still to be recorded in `pending_submission_ids`,
-- and `queued_entry_id` the queued one. Each entry keeps the id and the text of
-- everything it stands for, so that any part can be taken or refused.

local Entry = require("frontend.chat.entry")
local common = require("frontend.chat.common")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = {}

-- The place of the entry with this `local_id`, and the entry.
local function find(state, local_id)
  if not local_id then return nil end
  for index, entry in ipairs(state.entries) do
    if entry.local_id == local_id then return index, entry end
  end
end

local function with_entries(state, change)
  local entries = { table.unpack(state.entries) }
  change(entries)
  return shallow_merge(state, { entries = entries })
end

local function append(state, entry)
  return with_entries(state, function(entries) entries[#entries + 1] = entry end)
end

-- Entries after the removed one move up, so places kept in the state do too.
local function remove(state, index)
  local function moved(place) return place and place > index and place - 1 or place end
  return shallow_merge(with_entries(state, function(entries) table.remove(entries, index) end), {
    in_flight = moved(state.in_flight), active_turn_entry_start = moved(state.active_turn_entry_start),
  })
end

local function holding(entry, ids, texts)
  local held = Entry.set_text(entry, table.concat(texts, "\n"))
  held.submission_ids, held.submission_texts = ids, texts
  return held
end

local function show_sent(state, entry)
  return shallow_merge(append(state, entry), {
    pending_submission_ids = entry.submission_ids, pending_user_echo_id = entry.local_id,
  })
end

function M.is_queued_entry(state, entry)
  return state.queued_entry_id ~= nil and entry.local_id == state.queued_entry_id
end

function M.submit(state, text, busy, submission_id)
  local index, queued = find(state, busy and state.queued_entry_id)
  if index then
    local ids, texts = { table.unpack(queued.submission_ids) }, { table.unpack(queued.submission_texts) }
    ids[#ids + 1], texts[#texts + 1] = submission_id, text
    return with_entries(state, function(entries) entries[index] = holding(queued, ids, texts) end)
  end
  local entry = holding(Entry.user(text, submission_id), { submission_id }, { text })
  if not busy then return show_sent(state, entry) end
  return shallow_merge(append(state, entry), { queued_entry_id = entry.local_id })
end

-- A prompt that wasn't typed here, such as one from the command line.
function M.observe_external_submit(state, text, submission_id)
  for _, id in ipairs(state.pending_submission_ids or {}) do
    if id == submission_id then return state end
  end
  return show_sent(state, holding(Entry.user(text, submission_id), { submission_id }, { text }))
end

-- The lead took the first of what was queued, or all of it. That moves to the
-- end, where its answer will follow; the rest goes on waiting.
function M.accept_steered(state, submission_ids)
  local index, queued = find(state, state.queued_entry_id)
  if not index then return state, false end
  local ids, texts = queued.submission_ids, queued.submission_texts
  local count = submission_ids and #submission_ids or #ids
  if count == 0 or count > #ids then return state, false end
  for i = 1, count do
    if submission_ids and submission_ids[i] ~= ids[i] then return state, false end
  end
  if count == #ids then
    return shallow_merge(show_sent(remove(state, index), queued), { queued_entry_id = NIL_SENTINEL }), true
  end
  local taken = holding(Entry.user("", ids[1]),
    { table.unpack(ids, 1, count) }, { table.unpack(texts, 1, count) })
  local rest = holding(queued, { table.unpack(ids, count + 1) }, { table.unpack(texts, count + 1) })
  return show_sent(with_entries(state, function(entries) entries[index] = rest end), taken), true
end

-- The conversation recorded a message sent under these ids. Says whether an
-- entry on screen became it.
function M.reconcile_echo(state, submission_ids, message_id, turn_id)
  submission_ids = submission_ids or {}
  local _, queued = find(state, state.queued_entry_id)
  if queued and queued.submission_ids[1] == submission_ids[1] then
    state = M.accept_steered(state, submission_ids)
  end
  local recorded = {}
  for _, id in ipairs(submission_ids) do recorded[id] = true end
  for _, id in ipairs(state.pending_submission_ids or {}) do
    if not recorded[id] then return state, false end
  end
  local index, sent = find(state, state.pending_user_echo_id)
  if not index then return state, false end
  local message = Entry.bind_canonical(sent, message_id, turn_id)
  message.submission_texts = nil
  return shallow_merge(append(remove(state, index), message), {
    pending_submission_ids = NIL_SENTINEL, pending_user_echo_id = NIL_SENTINEL,
  }), true
end

-- The entry without this submission, or without the entry when it held no
-- other. Nothing when it doesn't hold it. Also returns the ids left.
local function without_submission(state, local_id, submission_id)
  local index, entry = find(state, local_id)
  if not index then return nil end
  local ids, texts = {}, {}
  for i, id in ipairs(entry.submission_ids) do
    if id ~= submission_id then ids[#ids + 1], texts[#texts + 1] = id, entry.submission_texts[i] end
  end
  if #ids == #entry.submission_ids then return nil end
  if #ids == 0 then return remove(state, index), ids end
  return with_entries(state, function(entries) entries[index] = holding(entry, ids, texts) end), ids
end

-- The lead refused a submission. Says whether it was one of these.
function M.reject(state, submission_id)
  local next_state, left = without_submission(state, state.queued_entry_id, submission_id)
  if next_state then
    if #left == 0 then next_state = shallow_merge(next_state, { queued_entry_id = NIL_SENTINEL }) end
    return next_state, true
  end
  next_state, left = without_submission(state, state.pending_user_echo_id, submission_id)
  if not next_state then return state, false end
  if #left > 0 then return shallow_merge(next_state, { pending_submission_ids = left }), true end
  next_state = shallow_merge(next_state, { pending_submission_ids = NIL_SENTINEL, pending_user_echo_id = NIL_SENTINEL })
  if state.active_turn_id == nil and state.in_flight == nil then
    next_state = shallow_merge(next_state, { pending = false, turn_started_at = NIL_SENTINEL })
  end
  return next_state, true
end

-- Put what was queued back into the prompt, before what is typed there.
function M.restore(state)
  local index, queued = find(state, state.queued_entry_id)
  if not index then return shallow_merge(state, { queued_entry_id = NIL_SENTINEL }), false end
  return shallow_merge(remove(state, index), {
    queued_entry_id = NIL_SENTINEL,
    pending_submission_ids = NIL_SENTINEL,
    pending_user_echo_id = NIL_SENTINEL,
    input_value = queued.text .. " " .. (state.input_value or ""),
  }), true
end

return M
