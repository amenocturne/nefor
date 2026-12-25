-- Changes to the transcript: the entries (entry.lua) in the list `state.entries`
-- (entry_list.lua). Each returns the state to go on with.
--
-- The result of a workflow can come at any moment. While the lead is in the middle of something
-- it waits in `held_graph_results`. It shows where the model reads of it, above the answer that
-- is about it, or when the lead has nothing to do any more.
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

-- The entry of the answer to this request, and its place if it has one already.
local function answer_to(state, request_id)
  local index, entry = state.entries:find("answer", request_id)
  if not index then return Entry.answer(request_id) end
  return entry.asking_again and Entry.next_attempt(entry) or entry, index
end

-- More of the answer to this request came. `change` returns what is new of its entry.
function M.extend_answer(state, request_id, change)
  local entry, index = answer_to(state, request_id)
  entry = with(entry, change(entry))
  -- Then nobody needs the attempt before it any more.
  if entry.broken_off and starts_with(entry.text, entry.broken_off) then entry = with(entry, { broken_off = NONE }) end
  state = index and M.replace(state, index, entry) or M.push(state, entry)
  return with(state, { awaiting_answer = false })
end

-- The answer to this request is whole. One that never streamed gets its entry here, if there is
-- anything to show in it.
function M.finish_answer(state, request_id, changes)
  local entry, index = answer_to(state, request_id)
  -- It takes the place of the attempt before it, also when it is only calls.
  entry = Entry.finished(with(entry, { broken_off = NONE }), changes)
  if index then state = M.replace(state, index, entry)
  elseif changes.text or changes.model or changes.duration_ms then state = M.push(state, entry) end
  return with(state, { awaiting_answer = false, waiting_since = NONE })
end

-- The provider asks again for the answer to this request.
function M.break_off(state, request_id)
  local index, entry = state.entries:find("answer", request_id)
  return index and M.replace(state, index, Entry.broke_off(entry)) or state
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

-- `ended` has its `output`, whether that is an `error`, and whether the call `started_workflow`,
-- which goes on.
function M.finish_tool_call(state, id, ended)
  local index, entry = state.entries:find("tool call", id)
  if not index then return state end
  return M.replace(state, index,
    with(entry, { output = ended.output, error = ended.error or NONE, started_workflow = ended.started_workflow }))
end

-- === The end of what the lead was doing ===

local function finish_answers(entries)
  for _, answer in ipairs(entries:all("streaming")) do
    entries:replace(entries:place_of(answer), Entry.finished(answer))
  end
end

-- `output_of(call)` is what a call shows that hasn't ended.
local function end_all(state, output_of)
  finish_answers(state.entries)
  for _, call in ipairs(state.entries:all("running")) do
    state.entries:replace(state.entries:place_of(call), with(call, { output = output_of(call), error = true }))
  end
  return with(state, { awaiting_answer = false, waiting_since = NONE })
end

-- The user stopped it, or the turn is over. A call can still get a result after that.
function M.stop_running(state) return end_all(state, function() return "interrupted" end) end

-- Nefor was killed. `results` is what the model reads as the result of each call, by its id.
function M.cut_off(state, results) return end_all(state, function(call) return results[call.id] end) end

-- === Results of workflows ===

-- Whether the lead is in the middle of something, or about to be.
local function is_busy(state) return state.active_turn_id ~= nil or state.awaiting_answer end

-- The model reads now how this workflow ended.
function M.show_held_result(state, run_id)
  local others = {}
  for _, entry in ipairs(state.held_graph_results) do
    if entry.run_id == run_id then state = M.push(state, entry) else others[#others + 1] = entry end
  end
  return with(state, { held_graph_results = others })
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
