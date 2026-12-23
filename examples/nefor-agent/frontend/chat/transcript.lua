-- Changes to the transcript: the list of entries (entry.lua) in `state.entries`.
--
-- An answer streams into the entry `state.in_flight` points at. The result of a
-- workflow can come at any moment; while the lead is in the middle of something
-- it waits in `held_graph_results`, so that it doesn't split a turn.

local Entry = require("frontend.chat.entry")
local common = require("frontend.chat.common")
local raw_selector = require("frontend.chat.raw_selector")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = {}

-- === Entries ===

function M.push_entry(state, entry)
  local entries = { table.unpack(state.entries) }
  entries[#entries + 1] = entry
  return shallow_merge(state, { entries = entries })
end

function M.replace_entry(state, index, entry)
  local entries = { table.unpack(state.entries) }
  entries[index] = entry
  return shallow_merge(state, { entries = entries })
end

-- The last entry `is_it` accepts, and its place.
local function find_last(state, is_it)
  for index = #state.entries, 1, -1 do
    if is_it(state.entries[index]) then return index, state.entries[index] end
  end
end

local function is_answering(entry)
  return entry.role == "assistant" and (entry.streaming or (entry.reasoning and entry.reasoning.streaming))
end

local function answering_index(state)
  return find_last(state, is_answering) or NIL_SENTINEL
end

-- An instruction file the lead read. Each shows once.
function M.add_instruction_file(state, notice)
  local seen = state.instruction_notice_ids
  if seen[notice.notice_id] then return state end
  return M.push_entry(
    shallow_merge(state, { instruction_notice_ids = shallow_merge(seen, { [notice.notice_id] = true }) }),
    Entry.agents_md(notice.path, notice.dir or notice.path, notice.text, notice.notice_id))
end

-- === Answers ===

-- The entry of this message, or the one being streamed when it has no id.
local function answer_entry(state, message_id)
  if message_id then return find_last(state, function(entry) return entry.message_id == message_id end) end
  return state.in_flight, state.entries[state.in_flight]
end

local function append_delta(state, message_id, turn_id, extend)
  local index, entry = answer_entry(state, message_id)
  if entry then
    state = M.replace_entry(state, index, extend(entry))
    return shallow_merge(state, { in_flight = answering_index(state), awaiting_answer = false })
  end
  state = M.push_entry(state, extend(Entry.bind_canonical(Entry.assistant_stream(), message_id, turn_id)))
  return shallow_merge(state, { in_flight = #state.entries, awaiting_answer = false })
end

function M.append_assistant_delta(state, delta, message_id, turn_id)
  return append_delta(state, message_id, turn_id, function(entry) return Entry.append_text(entry, delta) end)
end

function M.append_reasoning_delta(state, delta, message_id, turn_id)
  return append_delta(state, message_id, turn_id, function(entry) return Entry.append_reasoning(entry, delta) end)
end

-- An answer is complete. One that never streamed gets its entry here.
function M.finalize_assistant(state, text, model, duration_ms, message_id, turn_id)
  if text == "" then text = nil end
  local index, entry = answer_entry(state, message_id)
  if entry then
    if entry.reasoning and entry.reasoning.streaming then entry = Entry.finalize_reasoning(entry) end
    if message_id then entry = Entry.bind_canonical(entry, message_id, turn_id) end
    state = M.replace_entry(state, index, Entry.finalize(entry, { text = text, model = model, duration_ms = duration_ms }))
    state = shallow_merge(state, { in_flight = answering_index(state) })
  elseif text or model or duration_ms then
    entry = Entry.bind_canonical(Entry.assistant_stream(), message_id, turn_id)
    state = M.push_entry(state, Entry.finalize(entry, { text = text, model = model, duration_ms = duration_ms }))
  end
  return shallow_merge(state, { awaiting_answer = false, turn_started_at = NIL_SENTINEL })
end

-- Take back what streamed for a message that is no part of the transcript.
function M.discard_message(state, message_id)
  local entries, in_flight = {}, state.in_flight
  for index, entry in ipairs(state.entries) do
    if entry.message_id ~= message_id then
      entries[#entries + 1] = entry
      if index == state.in_flight then in_flight = #entries end
    elseif index == state.in_flight then
      in_flight = NIL_SENTINEL
    end
  end
  if #entries == #state.entries then return state end
  return shallow_merge(state, { entries = entries, in_flight = in_flight })
end

local function change_answer(state, is_it, change)
  local index, entry = find_last(state, function(e) return e.role == "assistant" and is_it(e) end)
  return index and M.replace_entry(state, index, change(entry)) or state
end

local function any() return true end

function M.attach_latest_assistant_stats(state, output_tokens, duration_ms)
  return change_answer(state, any, function(entry) return Entry.set_turn_stats(entry, output_tokens, duration_ms) end)
end

function M.attach_latest_assistant_terminal(state, terminal)
  return change_answer(state, any, function(entry) return Entry.set_turn_terminal(entry, terminal) end)
end

function M.attach_turn_terminal(state, turn_id, terminal)
  if not turn_id then return state end
  return change_answer(state, function(entry) return entry.turn_id == turn_id end,
    function(entry) return Entry.set_turn_terminal(entry, terminal) end)
end

-- === Tool calls ===

local function tool_call(state, id)
  return find_last(state, function(entry) return entry.kind == "tool_call" and entry.id == id end)
end

function M.upsert_tool_call(state, id, name, arguments, display, turn_id)
  local index, entry = tool_call(state, id)
  if index then
    return M.replace_entry(state, index, Entry.set_tool_call(entry, name, arguments, display, turn_id))
  end
  local selector, raw_number = raw_selector.assign(state.raw_selector)
  return shallow_merge(M.push_entry(state, Entry.tool_call(id, name, arguments, display, turn_id, raw_number)),
    { raw_selector = selector })
end

function M.attach_tool_end(state, id, output, failed, completion_delivery)
  local index, entry = tool_call(state, id)
  if not index then return state end
  return M.replace_entry(state, index, Entry.set_output(entry, output or "", failed, completion_delivery))
end

local function is_open_tool(entry)
  return entry.kind == "tool_call" and entry.output == nil and not entry.historical_unsettled
end

-- === The end of what the lead was doing ===

-- Stop everything still running in the transcript. Tool calls without a result
-- are shown as interrupted, unless one can still come.
function M.close_lead_unit(state, keep_open_tools)
  local entries = {}
  for index, entry in ipairs(state.entries) do
    if index == state.in_flight then
      if entry.reasoning and entry.reasoning.streaming then entry = Entry.finalize_reasoning(entry) end
      if entry.streaming then entry = Entry.finalize(entry) end
    elseif is_open_tool(entry) and not keep_open_tools then
      entry = Entry.set_output(entry, "interrupted", true)
    end
    entries[index] = entry
  end
  return shallow_merge(state, {
    entries = entries, in_flight = NIL_SENTINEL, awaiting_answer = false, turn_started_at = NIL_SENTINEL,
  })
end

-- Whether the lead is in the middle of something. A tool call counts until the
-- next message, which would mean its result never comes.
local function is_busy(state)
  if state.active_turn_id or state.awaiting_answer or state.in_flight then return true end
  local _, last = find_last(state, function(entry)
    return is_open_tool(entry) or entry.role == "assistant" or entry.role == "user"
  end)
  return last ~= nil and is_open_tool(last)
end

function M.append_graph_result(state, entry)
  if not is_busy(state) then return M.push_entry(state, entry) end
  local waiting = { table.unpack(state.held_graph_results or {}) }
  waiting[#waiting + 1] = entry
  return shallow_merge(state, { held_graph_results = waiting })
end

function M.flush_graph_results(state)
  if not state.held_graph_results then return state end
  for _, entry in ipairs(state.held_graph_results) do state = M.push_entry(state, entry) end
  return shallow_merge(state, { held_graph_results = NIL_SENTINEL })
end

function M.flush_graph_results_if_stable(state)
  return is_busy(state) and state or M.flush_graph_results(state)
end

return M
