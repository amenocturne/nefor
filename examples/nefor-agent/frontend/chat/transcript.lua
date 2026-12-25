-- Changes to the transcript: the list of entries (entry.lua) in `state.entries`.
--
-- An answer streams into the entry `state.in_flight` points at. The result of a workflow can
-- come at any moment; while the lead is in the middle of something it waits in
-- `held_graph_results`, so that it doesn't split a turn.
local common = require("frontend.chat.common")
local Entry = require("frontend.chat.entry")
local with = common.with
local NONE = common.NONE

local M = {}

-- === The list ===

function M.push(state, entry)
  return with(state, { entries = common.appended(state.entries, entry) })
end

function M.replace(state, index, entry)
  local entries = { table.unpack(state.entries) }
  entries[index] = entry
  return with(state, { entries = entries })
end

-- The entry goes away, and those after it move up.
function M.remove(state, index)
  local entries, in_flight = { table.unpack(state.entries) }, state.in_flight
  table.remove(entries, index)
  if in_flight == index then in_flight = NONE
  elseif in_flight and in_flight > index then in_flight = in_flight - 1 end
  return with(state, { entries = entries, in_flight = in_flight })
end

-- The place of the last entry that `is_it` accepts, and the entry.
function M.find_last(state, is_it)
  for index = #state.entries, 1, -1 do
    if is_it(state.entries[index]) then return index, state.entries[index] end
  end
end

-- The transcript shows the instruction files the lead read, each once. What its subagents
-- read stays out of it.
function M.instruction_file_read(state, notice)
  if notice.invocation.principal ~= "lead" then return state end
  local shown = M.find_last(state, function(entry) return entry.notice_id == notice.notice_id end)
  return shown and state or M.push(state, Entry.agents_md(notice))
end

-- === Answers ===

local function is_streaming(entry)
  return entry.role == "assistant" and (entry.streaming or entry.reasoning ~= nil and entry.reasoning.streaming)
end

local function find_message(state, message_id)
  return M.find_last(state, function(entry) return entry.message_id == message_id end)
end

-- The last answer of this turn, and its place.
function M.answer_of_turn(state, turn_id)
  return M.find_last(state, function(entry) return entry.role == "assistant" and entry.turn_id == turn_id end)
end

local function starts_with(text, beginning)
  return text:sub(1, #beginning) == beginning
end

-- The entry of this message, and its place if it has one already.
local function answer_in(state, message_id, turn_id)
  local index, entry = find_message(state, message_id)
  if index then return entry, index end
  index, entry = M.answer_of_turn(state, turn_id)
  if index and entry.asking_again then return Entry.next_attempt(entry, message_id), index end
  return Entry.answer(message_id, turn_id)
end

-- More of the answer in this message came. `change` returns what is new of its entry.
function M.extend_answer(state, message_id, turn_id, change)
  local entry, index = answer_in(state, message_id, turn_id)
  entry = with(entry, change(entry))
  -- Then nobody needs the attempt before it any more.
  if entry.broken_off and starts_with(entry.text, entry.broken_off) then entry = with(entry, { broken_off = NONE }) end
  state = index and M.replace(state, index, entry) or M.push(state, entry)
  return with(state, { in_flight = M.find_last(state, is_streaming) or NONE, awaiting_answer = false })
end

-- The answer in this message is whole, or the one that streams when no message is given. One
-- that never streamed gets its entry here, if there is anything to show in it.
function M.finish_answer(state, message_id, turn_id, changes)
  local index, entry = state.in_flight, state.entries[state.in_flight]
  if message_id then index, entry = find_message(state, message_id) end
  if index then
    -- A whole message takes the place of the attempt before it, also when it is only calls.
    if message_id then entry = with(entry, { broken_off = NONE }) end
    state = M.replace(state, index, Entry.finished(entry, changes))
    state = with(state, { in_flight = M.find_last(state, is_streaming) or NONE })
  elseif changes.text or changes.model or changes.duration_ms then
    state = M.push(state, Entry.finished(Entry.answer(message_id, turn_id), changes))
  end
  return with(state, { awaiting_answer = false, turn_started_at = NONE })
end

-- The provider asks again for the answer in this message.
function M.break_off(state, message_id)
  local index, entry = find_message(state, message_id)
  return index and M.replace(state, index, Entry.broke_off(entry)) or state
end

-- Take back what streamed for a message that is no part of the transcript.
function M.discard_message(state, message_id)
  local index = find_message(state, message_id)
  return index and M.remove(state, index) or state
end

-- === Tool calls ===

local function is_tool_call(entry) return entry.kind == "tool_call" end

local function find_tool_call(state, id)
  return M.find_last(state, function(entry) return is_tool_call(entry) and entry.id == id end)
end

-- A tool is called, or more is known about its call: its name, its arguments and so on.
function M.show_tool_call(state, id, changes)
  local index, entry = find_tool_call(state, id)
  if index then return M.replace(state, index, with(entry, changes)) end
  local _, last = M.find_last(state, is_tool_call)
  local number = last and last.raw_number + 1 or 1
  return M.push(state, with(Entry.tool_call(id, number), changes))
end

-- `ended` has its `output`, whether that is an `error`, and its `completion_delivery`.
function M.finish_tool_call(state, id, ended)
  local index, entry = find_tool_call(state, id)
  if not index then return state end
  return M.replace(state, index, with(entry, {
    output = ended.output or "", error = ended.error,
    completion_delivery = ended.completion_delivery or NONE, abandoned = NONE,
  }))
end

-- Whether its result can still come. A session can end before a tool did; its call is then
-- `abandoned`.
local function is_running_tool(entry)
  return is_tool_call(entry) and entry.output == nil and not entry.abandoned
end

-- === The end of what the lead was doing ===

-- Stop everything still running in the transcript. Tool calls without a result are shown as
-- interrupted, unless one can still come.
function M.stop_running(state, keep_tools)
  local entries = {}
  for index, entry in ipairs(state.entries) do
    if index == state.in_flight then
      entry = Entry.finished(entry)
    elseif is_running_tool(entry) and not keep_tools then
      entry = with(entry, { output = "interrupted", error = true })
    end
    entries[index] = entry
  end
  return with(state, { entries = entries, in_flight = NONE, awaiting_answer = false, turn_started_at = NONE })
end

-- The entries of a saved session. Its answers are as whole as they get, and tools that were
-- running will never say how they ended.
function M.nothing_running(entries)
  local settled = {}
  for index, entry in ipairs(entries) do
    if is_streaming(entry) then entry = Entry.finished(entry) end
    if is_running_tool(entry) then entry = with(entry, { abandoned = true }) end
    settled[index] = entry
  end
  return settled
end

-- === Results of workflows ===

-- Whether the lead is in the middle of something. A tool call counts until the next message,
-- which would mean its result never comes.
local function is_busy(state)
  if state.active_turn_id or state.awaiting_answer or state.in_flight then return true end
  local _, last = M.find_last(state, function(entry)
    return is_running_tool(entry) or entry.role == "assistant" or entry.role == "user"
  end)
  return last ~= nil and is_running_tool(last)
end

function M.show_held_results(state)
  if #state.held_graph_results == 0 then return state end
  for _, entry in ipairs(state.held_graph_results) do state = M.push(state, entry) end
  return with(state, { held_graph_results = {} })
end

function M.show_held_results_if_idle(state)
  return is_busy(state) and state or M.show_held_results(state)
end

function M.add_graph_result(state, entry)
  if not is_busy(state) then return M.push(state, entry) end
  return with(state, { held_graph_results = common.appended(state.held_graph_results, entry) })
end

return M
