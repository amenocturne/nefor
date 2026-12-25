-- Changes to the transcript: the entries (entry.lua) in the list `state.entries`
-- (entry_list.lua). Each returns the state to go on with.
--
-- The result of a workflow can come at any moment. While the lead is in the middle of something
-- it waits in `held_graph_results`, so that it doesn't split a turn.
local common = require("frontend.chat.common")
local Entry = require("frontend.chat.entry")
local with = common.with
local NONE = common.NONE

local M = {}

-- === The list ===

function M.push(state, entry)
  state.entries:push(entry)
  return state
end

function M.replace(state, index, entry)
  state.entries:replace(index, entry)
  return state
end

function M.remove(state, index)
  state.entries:remove(index)
  return state
end

-- The transcript shows the instruction files the lead read, each once. What its subagents
-- read stays out of it.
function M.instruction_file_read(state, notice)
  if notice.invocation.principal ~= "lead" then return state end
  return state.entries:find("notice", notice.notice_id) and state or M.push(state, Entry.agents_md(notice))
end

-- === Answers ===

function M.is_streaming(state) return state.entries:find("streaming") ~= nil end

local function starts_with(text, beginning)
  return text:sub(1, #beginning) == beginning
end

-- The entry of this message, and its place if it has one already.
local function answer_in(state, message_id, turn_id)
  local index, entry = state.entries:find("message", message_id)
  if index then return entry, index end
  index, entry = state.entries:find("answer", turn_id)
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
  return with(state, { awaiting_answer = false })
end

-- The answer in this message is whole, or the one that streams when no message is given. One
-- that never streamed gets its entry here, if there is anything to show in it.
function M.finish_answer(state, message_id, turn_id, changes)
  local index, entry
  if message_id then index, entry = state.entries:find("message", message_id)
  else index, entry = state.entries:find("streaming") end
  if index then
    -- A whole message takes the place of the attempt before it, also when it is only calls.
    if message_id then entry = with(entry, { broken_off = NONE }) end
    state = M.replace(state, index, Entry.finished(entry, changes))
  elseif changes.text or changes.model or changes.duration_ms then
    state = M.push(state, Entry.finished(Entry.answer(message_id, turn_id), changes))
  end
  return with(state, { awaiting_answer = false, turn_started_at = NONE })
end

-- The provider asks again for the answer in this message.
function M.break_off(state, message_id)
  local index, entry = state.entries:find("message", message_id)
  return index and M.replace(state, index, Entry.broke_off(entry)) or state
end

-- Take back what streamed for a message that is no part of the transcript. Returns nothing when
-- nothing did.
function M.discard_message(state, message_id)
  local index = state.entries:find("message", message_id)
  return index and M.remove(state, index) or nil
end

-- === Tool calls ===

-- A tool is called, or more is known about its call: its name, its arguments and so on.
function M.show_tool_call(state, id, changes)
  local index, entry = state.entries:find("tool call", id)
  if index then return M.replace(state, index, with(entry, changes)) end
  local _, last = state.entries:find("tool call")
  local number = last and last.raw_number + 1 or 1
  return M.push(state, with(Entry.tool_call(id, number), changes))
end

-- `ended` has its `output`, whether that is an `error`, and its `completion_delivery`.
function M.finish_tool_call(state, id, ended)
  local index, entry = state.entries:find("tool call", id)
  if not index then return state end
  return M.replace(state, index, with(entry, {
    output = ended.output or "", error = ended.error,
    completion_delivery = ended.completion_delivery or NONE, abandoned = NONE,
  }))
end

-- === The end of what the lead was doing ===

local function finish_answers(entries)
  for _, answer in ipairs(entries:all("streaming")) do
    entries:replace(entries:place_of(answer), Entry.finished(answer))
  end
end

local function end_tool_calls(entries, changes)
  for _, call in ipairs(entries:all("running")) do
    entries:replace(entries:place_of(call), with(call, changes))
  end
end

-- Stop everything still running in the transcript. Tool calls without a result are shown as
-- interrupted, unless one can still come.
function M.stop_running(state, keep_tools)
  finish_answers(state.entries)
  if not keep_tools then end_tool_calls(state.entries, { output = "interrupted", error = true }) end
  return with(state, { awaiting_answer = false, turn_started_at = NONE })
end

-- The transcript of a saved session ends here. Its answers are as whole as they get, and tools
-- that were running will never say how they ended: their calls are `abandoned`.
function M.nothing_runs(state)
  finish_answers(state.entries)
  end_tool_calls(state.entries, { abandoned = true })
  return state
end

-- === Results of workflows ===

-- Whether the lead is in the middle of something. A tool call counts until the next message,
-- which would mean its result never comes.
local function is_busy(state)
  if state.active_turn_id or state.awaiting_answer or M.is_streaming(state) then return true end
  local call, message = state.entries:find("running"), state.entries:find("said")
  return call ~= nil and call > (message or 0)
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
