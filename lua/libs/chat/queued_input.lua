local Entry = require("libs.chat.entry")

local M = {}

local function copy_table(source)
  local out = {}
  for key, value in pairs(source or {}) do out[key] = value end
  return out
end

local function copy_entries(entries)
  local out = {}
  for idx, entry in ipairs(entries or {}) do out[idx] = entry end
  return out
end

local function push_entry(state, entry)
  local entries = copy_entries(state.entries)
  entries[#entries + 1] = entry
  local next_state = copy_table(state)
  next_state.entries = entries
  return next_state
end

local function owned_index(state, owner_id)
  if type(owner_id) ~= "string" then return nil end
  for idx, entry in ipairs(state.entries or {}) do
    if type(entry) == "table" and entry.local_id == owner_id then return idx end
  end
  return nil
end

local function join_with_one_space(left, right)
  left = type(left) == "string" and left or ""
  right = type(right) == "string" and right or ""
  if left == "" then return right end
  if right == "" then return left .. " " end
  return left .. " " .. right
end

function M.is_queued_entry(state, entry)
  return type(state.queued_entry_id) == "string"
    and type(entry) == "table"
    and entry.local_id == state.queued_entry_id
end

local function optimistic_user(text, submission_id)
  local entry = Entry.user(text, submission_id)
  entry.submission_texts = { text }
  return entry
end

function M.submit(state, text, busy, submission_id)
  if busy then
    local idx = owned_index(state, state.queued_entry_id)
    local old = idx and state.entries[idx] or nil
    if old ~= nil then
      local entries = copy_entries(state.entries)
      entries[idx] = Entry.set_text(old, old.text .. "\n" .. text)
      local submission_ids = copy_entries(old.submission_ids)
      submission_ids[#submission_ids + 1] = submission_id
      entries[idx].submission_ids = submission_ids
      local submission_texts = copy_entries(old.submission_texts)
      submission_texts[#submission_texts + 1] = text
      entries[idx].submission_texts = submission_texts
      local next_state = copy_table(state)
      next_state.entries = entries
      return next_state
    end

    local next_state = push_entry(state, optimistic_user(text, submission_id))
    next_state.queued_entry_id = next_state.entries[#next_state.entries].local_id
    return next_state
  end

  local next_state = push_entry(state, optimistic_user(text, submission_id))
  local entry = next_state.entries[#next_state.entries]
  next_state.pending_submission_ids = entry.submission_ids
  next_state.pending_user_echo_id = entry.local_id
  return next_state
end

-- The backend has promoted the queue into the next canonical turn. Reposition
-- its optimistic row at the causal boundary and transfer ownership to the
-- durable projection acknowledgement. The row remains visible throughout.
function M.accept_steered(state, submission_ids, text)
  local idx = owned_index(state, state.queued_entry_id)
  if idx == nil then return state, false end

  local owned = state.entries[idx]
  local remainder
  if submission_ids ~= nil then
    local owned_ids = owned.submission_ids or {}
    if #submission_ids == 0 or #submission_ids > #owned_ids then return state, false end
    for i, id in ipairs(submission_ids) do
      if id ~= owned_ids[i] then return state, false end
    end
    if #submission_ids < #owned_ids then
      if type(text) ~= "string" or owned.text:sub(1, #text + 1) ~= text .. "\n" then return state, false end
      remainder = Entry.set_text(owned, owned.text:sub(#text + 2))
      remainder.submission_ids, remainder.submission_texts = {}, {}
      local prefix_texts = {}
      for i = 1, #owned_ids do
        if i <= #submission_ids then
          prefix_texts[#prefix_texts + 1] = owned.submission_texts[i]
        else
          remainder.submission_ids[#remainder.submission_ids + 1] = owned_ids[i]
          remainder.submission_texts[#remainder.submission_texts + 1] = owned.submission_texts[i]
        end
      end
      owned = Entry.user(text, submission_ids[1])
      owned.submission_ids = copy_entries(submission_ids)
      owned.submission_texts = prefix_texts
    end
  end
  local entries = {}
  for entry_idx, entry in ipairs(state.entries or {}) do
    if entry_idx ~= idx then entries[#entries + 1] = entry
    elseif remainder then entries[#entries + 1] = remainder end
  end
  entries[#entries + 1] = owned

  local next_state = copy_table(state)
  next_state.entries = entries
  next_state.queued_entry_id = remainder and remainder.local_id or nil
  next_state.pending_submission_ids = owned.submission_ids
  next_state.pending_user_echo_id = owned.local_id
  if type(state.in_flight) == "number" then
    if state.in_flight > idx and not remainder then
      next_state.in_flight = state.in_flight - 1
    elseif state.in_flight == idx then
      next_state.in_flight = nil
    end
  end
  return next_state, true
end

function M.observe_external_submit(state, text, submission_id)
  if type(submission_id) ~= "string" then return state, false end
  for _, id in ipairs(state.pending_submission_ids or {}) do
    if id == submission_id then return state, true end
  end
  local next_state = push_entry(state, optimistic_user(text, submission_id))
  local entry = next_state.entries[#next_state.entries]
  next_state.pending_submission_ids = entry.submission_ids
  next_state.pending_user_echo_id = entry.local_id
  return next_state, true
end

function M.reconcile_echo(state, submission_ids, message_id, turn_id, text)
  if type(submission_ids) ~= "table" then return state, false end
  -- Canonical projection can precede the loop's queue receipt on the bus.
  -- Claim only its identified prefix, never later queued submissions.
  local queue_idx = owned_index(state, state.queued_entry_id)
  if queue_idx and submission_ids[1] == (state.entries[queue_idx].submission_ids or {})[1] then
    state = select(1, M.accept_steered(state, submission_ids, text))
  end
  local acknowledged = {}
  for _, id in ipairs(submission_ids) do acknowledged[id] = true end
  local matched = false
  for _, id in ipairs(state.pending_submission_ids or {}) do
    if not acknowledged[id] then return state, false end
    matched = true
  end
  if not matched then return state, false end

  local idx = owned_index(state, state.pending_user_echo_id)
  local owned = idx and state.entries[idx] or nil
  local next_state = copy_table(state)
  next_state.pending_submission_ids = nil
  next_state.pending_user_echo_id = nil
  if owned and owned.role == "user" then
    local entries = {}
    for entry_idx, entry in ipairs(state.entries or {}) do
      if entry_idx ~= idx then entries[#entries + 1] = entry end
    end
    local canonical = Entry.bind_canonical(owned, message_id, turn_id)
    canonical.submission_texts = nil
    entries[#entries + 1] = canonical
    next_state.entries = entries
    if type(state.in_flight) == "number" and state.in_flight > idx then
      next_state.in_flight = state.in_flight - 1
    end
    return next_state, true
  end
  return next_state, false
end

local function reject_owned(state, idx, submission_id)
  if idx == nil then return nil end
  local entry = state.entries[idx]
  local ids, texts = {}, {}
  for i, id in ipairs(entry.submission_ids) do
    if id ~= submission_id then
      ids[#ids + 1] = id
      texts[#texts + 1] = entry.submission_texts[i]
    end
  end
  if #ids == #entry.submission_ids then return nil end

  local next_state = copy_table(state)
  local entries = copy_entries(state.entries)
  next_state.entries = entries
  if #ids > 0 then
    local remainder = Entry.set_text(entry, table.concat(texts, "\n"))
    remainder.submission_ids, remainder.submission_texts = ids, texts
    entries[idx] = remainder
  else
    table.remove(entries, idx)
    if state.in_flight and state.in_flight > idx then
      next_state.in_flight = state.in_flight - 1
    end
    if state.active_turn_entry_start and state.active_turn_entry_start > idx then
      next_state.active_turn_entry_start = state.active_turn_entry_start - 1
    end
  end
  return next_state, ids
end

-- Only an optimistic owner can consume a rejection, never a canonical row.
function M.reject(state, submission_id)
  local next_state, ids = reject_owned(state, owned_index(state, state.queued_entry_id), submission_id)
  if next_state then
    if #ids == 0 then next_state.queued_entry_id = nil end
    return next_state, true
  end
  next_state, ids = reject_owned(state, owned_index(state, state.pending_user_echo_id), submission_id)
  if not next_state then return state, false end
  next_state.pending_submission_ids = #ids > 0 and ids or nil
  if #ids == 0 then
    next_state.pending_user_echo_id = nil
    if state.active_turn_id == nil and state.in_flight == nil then
      next_state.pending = false
      next_state.turn_started_at = nil
    end
  end
  return next_state, true
end

local function take_queued_entry(state)
  local next_state = copy_table(state)
  next_state.queued_entry_id = nil
  local idx = owned_index(state, state.queued_entry_id)
  if idx == nil then return next_state end

  local entries = copy_entries(state.entries)
  local queued = table.remove(entries, idx)
  next_state.entries = entries
  if type(state.in_flight) == "number" and state.in_flight > idx then
    next_state.in_flight = state.in_flight - 1
  end
  return next_state, queued
end

function M.discard(state)
  local next_state = take_queued_entry(state)
  return next_state
end

function M.restore(state)
  local next_state, queued = take_queued_entry(state)
  if queued == nil then return next_state, false end

  next_state.pending_submission_ids = nil
  next_state.pending_user_echo_id = nil
  next_state.input_value = join_with_one_space(queued.text, state.input_value)
  return next_state, true
end

return M
