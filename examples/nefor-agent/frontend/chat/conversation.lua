-- The lead's conversation on the screen: what the nodes of the lead and its provider say of it
-- changes the transcript, and what the state says about the turn.
--
--   mag/lead.mag                                 here
--   the lead's turn begins, …                    active_turn_id
--   … its model is asked something, …            prompts and results of tools show as read
--   … and answers                                the answer, and the calls in it
--   … the turn ends                              nothing runs any more; an error, if it failed
--
-- The chat keeps its own copy of the conversation in `state.histories`, from the same messages
-- (lua/libs/conversation-history.lua). It has what the model reads, and the transcript what the
-- user should see of it.
--
-- A saved session goes the same way, row by row (`replay`).
local approval = require("nefor.approval_protocol")
local chat = require("nefor.chat_protocol")
local context_usage = require("nefor.context_usage")
local conversation = require("nefor.conversation_protocol")
local image_media = require("nefor.image_media")
local lead = require("nefor.lead_protocol")
local provider = require("nefor.provider_protocol")
local session = require("nefor.session_protocol")
local tool = require("nefor.tool_protocol")
local conversation_history = require("libs.conversation-history")
local clock = require("frontend.chat.clock")
local common = require("frontend.chat.common")
local Entry = require("frontend.chat.entry")
local inspector_state = require("frontend.chat.inspector_state")
local model_selection = require("frontend.chat.model_selection")
local prompt = require("frontend.chat.prompt")
local queued_input = require("frontend.chat.queued_input")
local toasts = require("frontend.chat.toasts")
local transcript = require("frontend.chat.transcript")
local with = common.with
local NONE = common.NONE

local M = {}

-- What a message of the bus changes, by its kind. It is in the copy of the conversation already.
local on = {}

local function history_of(state) return state.histories.conversations[state.conversation_id] end

on[lead.model_in_use.kind] = function(state, message)
  return model_selection.in_use(with(state, { conversation_id = message.conversation_id }), message)
end

-- === What the model reads ===

local read = {} -- by the role of the message

-- How a workflow ended has an entry of its own, which says more than the model reads.
function read.user(state, message, place)
  if message.workflow then return transcript.show_held_result(state, message.workflow) end
  return queued_input.read(state, message, place)
end

function read.tool(state, message)
  local output = message.content
  if image_media.is_image(output) then output = "[Image result: " .. output.media_type .. "]" end
  return transcript.finish_tool_call(state, message.tool_call_id,
    { output = output, error = message.failed, started_workflow = message.started_workflow })
end

on[conversation.added.kind] = function(state, added)
  local before = #history_of(state).messages - #added.messages
  for i, message in ipairs(added.messages) do
    if read[message.role] then state = read[message.role](state, message, before + i) end
  end
  return prompt.refresh_completion(state)
end

on[provider.generate.kind] = function(state, asked)
  state = on[conversation.added.kind](state, asked)
  return with(state, { request = { id = asked.request_id }, awaiting_answer = true,
    waiting_since = state.waiting_since or clock.now_ms() })
end

-- === What it answers ===

local answered = {} -- by the `event` of the provider

function answered.text_delta(state, event)
  return transcript.extend_answer(state, event.request_id, function(answer)
    return { text = answer.text .. event.text }
  end)
end

function answered.reasoning_delta(state, event)
  return transcript.extend_answer(state, event.request_id, function(answer)
    local before = answer.reasoning and answer.reasoning.text or ""
    return { reasoning = { text = before .. event.text, streaming = true } }
  end)
end

function answered.usage(state, event)
  return with(state, { request = with(state.request, { usage = event.usage }) })
end

-- The provider asks again. Until the answer is there, the user can go on reading what came of it.
function answered.retry(state, event) return transcript.break_off(state, event.request_id) end

function answered.completed(state, event)
  local usage, text = state.request.usage or {}, event.message.content
  state = transcript.finish_answer(state, event.request_id, {
    text = text ~= "" and text or nil,
    model = event.model, duration_ms = event.duration_ms,
    output_tokens = usage.output_tokens or usage.completion_tokens,
  })
  for _, call in ipairs(event.message.tool_calls) do
    state = transcript.show_tool_call(state, call.id, { name = call.name, arguments = call.arguments })
  end
  return prompt.refresh_completion(with(state, {
    request = NONE, current_context_tokens = context_usage.total(event.latest_response_usage),
  }))
end

-- The turn ends with it, and that says why. Only the provider knows whether to ask again helps.
function answered.failed(state, event)
  return with(state, { request = NONE, failure_passes = event.passing == true or NONE })
end

-- === Compactions ===

on[provider.compact.kind] = function(state, asked)
  local by_user = state.pending.compaction
  return transcript.push(with(state, { pending = with(state.pending, { compaction = NONE }) }),
    Entry.compaction("pending", { request_id = asked.request_id, provider = asked.provider, model = asked.model,
      trigger = by_user and "manual" or "automatic" }))
end

local function compaction_ended(state, request_id, status, reason)
  local place, entry = state.entries:find("compaction", request_id)
  -- The notice that it is tried again has the same id.
  return transcript.replace(toasts.drop(state, "id", request_id), place, Entry.compaction(status, entry, reason))
end

local compacted = {}

function compacted.compacted(state, event)
  return with(compaction_ended(state, event.request_id, "complete"), { current_context_tokens = NONE })
end

function compacted.failed(state, event)
  return compaction_ended(state, event.request_id, "failed", event.error)
end

-- === What a provider says, and what it is told to stop ===

on[provider.event.kind] = function(state, event)
  local expected
  if state.request and state.request.id == event.request_id then expected = answered
  elseif state.entries:find("compaction", event.request_id) then expected = compacted end
  local change = expected and expected[event.event]
  return change and change(state, event) or state
end

on[provider.cancel.kind] = function(state, cancelled)
  if state.entries:find("compaction", cancelled.request_id) then
    return compaction_ended(state, cancelled.request_id, "interrupted")
  end
  return with(state, { request = NONE })
end

-- === The turn ===

on[conversation.turn_started.kind] = function(state, started)
  -- What the inspector has of the lead's last turn would grow with the session.
  return with(inspector_state.forget_activity(state, lead.RUN), {
    active_turn_id = started.turn, turn_started_at = clock.now_ms(), failure_passes = NONE,
    awaiting_answer = true, waiting_since = state.waiting_since or clock.now_ms(),
  })
end

on[conversation.turn_ended.kind] = function(state, ended)
  state = transcript.stop_running(toasts.drop(state, "turn_id", ended.turn))
  state = with(state, { active_turn_id = NONE, turn_started_at = NONE })
  if ended.how == "Final" then return state end
  state = transcript.show_held_results(state)
  if ended.how == "Cancelled" then return transcript.push(state, Entry.system("interrupted by user")) end
  return transcript.push(state, Entry.error("The turn has failed", ended.error.message, state.failure_passes))
end

-- The lead is gone, and nobody will answer what was sent to it.
on[lead.ended.kind] = function(state, ended)
  state = queued_input.restore(transcript.stop_running(state), true)
  return transcript.push(with(state, { active_turn_id = NONE, turn_started_at = NONE }), Entry.error("The lead has ended",
    ended.message .. "\nUse /resume or /new to go on."))
end

-- === Going back ===

-- The prompts that the user can go back to, the oldest first: { place, text }, with the place in
-- the conversation.
function M.prompts(state)
  local prompts, history = {}, history_of(state)
  for place, message in ipairs(history and history.messages or {}) do
    if message.role == "user" and not message.workflow then
      prompts[#prompts + 1] = { place = place, text = message.content }
    end
  end
  return prompts
end

-- Asks everybody to go back to where this prompt wasn't said.
function M.rewind(state, prompt_picked)
  return conversation.rewound { conversation_id = state.conversation_id,
    length = #history_of(state).messages, keep = prompt_picked.place - 1 }
end

-- When something was said meanwhile, nobody goes back.
on[conversation.rewound.kind] = function(state, rewound)
  if #history_of(state).messages ~= rewound.keep then
    return with(state, { popup = { variant = "warning", title = "Rewind unavailable",
      body = "The conversation changed before this rewind could be applied." } })
  end
  local place, said = state.entries:find("prompt", rewound.keep + 1)
  state.entries:cut(place)
  return with(state, {
    held_graph_results = {}, raw_tool_id = NONE,
    current_context_tokens = conversation_history.used(state.histories, state.conversation_id) or NONE,
    input_value = said.text,
    rewind_notice = "Rewound to before this prompt — edit and send to continue",
  })
end

-- === Beside the conversation ===

-- A workflow of a saved session has ended (see below).
local function has_ended(state, run_id)
  local open = {}
  for _, workflow in ipairs(state.open_workflows) do
    if workflow.run_id ~= run_id then open[#open + 1] = workflow end
  end
  return with(state, { open_workflows = open })
end

on[chat.graph_result_appended.kind] = function(state, ended)
  state = has_ended(state, ended.run_id)
  return transcript.add_graph_result(state, Entry.graph_result(ended))
end

on[chat.instruction_notice.kind] = function(state, notice) return transcript.instruction_file_read(state, notice) end

-- === One message ===

-- Another agent's conversation isn't shown.
local function is_of_another(state, message)
  return message.kind ~= lead.model_in_use.kind and message.conversation_id ~= nil
    and message.conversation_id ~= state.conversation_id
end

-- What comes of a message, which is one of `M.kinds`.
function M.heard(state, message)
  if is_of_another(state, message) then return state end
  conversation_history.observe(state.histories, message)
  return on[message.kind] and on[message.kind](state, message) or state
end

on[conversation.opened.kind] = function(state) return state end

M.kinds = {}
for kind in pairs(on) do M.kinds[kind] = true end

-- === Saved sessions ===

on[chat.compaction_requested.kind] = function(state)
  return with(state, { pending = with(state.pending, { compaction = true }) })
end

-- What was sent and never read comes back into the input. What the user took back was theirs
-- again before nefor ended.
on[chat.submitted.kind] = function(state, prompt)
  if prompt.text == "" then return state end
  return queued_input.submit(state, { id = prompt.submission_id, text = prompt.text }, true)
end

on[chat.cancel_requested.kind] = queued_input.forget

on[lead.workflow_started.kind] = function(state, started)
  return with(state, { open_workflows = common.appended(state.open_workflows, started) })
end

on[lead.workflow_ended.kind] = function(state, ended) return has_ended(state, ended.run_id) end

local function results_of_calls(state)
  local results, history = {}, history_of(state)
  for _, message in ipairs(history and history.messages or {}) do
    if message.role == "tool" then results[message.tool_call_id] = message.content end
  end
  return results
end

-- Another nefor has opened the session. What the one before was doing has ended without a word.
-- The user reads what the model is told of that.
on[session.session_start.kind] = function(state)
  state = transcript.show_held_results(transcript.cut_off(state, results_of_calls(state)))
  for _, workflow in ipairs(state.open_workflows) do
    state = transcript.push(state, Entry.graph_result { run_id = workflow.run_id, run_name = workflow.run_name,
      status = "cut off", error = tool.cut_off("The workflow " .. workflow.run_name) })
  end
  for _, entry in ipairs(state.entries:all("compacting")) do
    state = compaction_ended(state, entry.request_id, "interrupted")
  end
  state = queued_input.restore(with(state, { input_value = "" }))
  return with(state, { active_turn_id = NONE, turn_started_at = NONE, request = NONE, pending = {}, open_workflows = {} })
end

-- For the copy of the conversation: which calls still waited for the user.
for _, message in ipairs { approval.gate_permission_requested, approval.permission_decided, approval.permission_closed } do
  on[message.kind] = function(state) return state end
end

-- Whether a message of this kind says something about what the user saw.
function M.is_needed(kind) return on[kind] ~= nil or tool.has_addressed_kind(kind, tool.invoke) end

-- What the user sees of a session that is opened again: `messages` are those of the kinds that
-- are needed, in the order in which they were said. They go to a chat of their own, whose state is
-- `staged`.
function M.replay(state, staged, messages)
  for _, message in ipairs(messages) do
    staged = transcript.show_held_results_if_idle(M.heard(staged, message))
  end
  staged = M.heard(staged, { kind = session.session_start.kind })
  state = with(state, {
    entries = staged.entries, histories = staged.histories, conversation_id = staged.conversation_id,
    provider = staged.provider, model = staged.model, model_from_history = staged.conversation_id ~= nil,
    current_context_tokens = staged.current_context_tokens,
    -- The user can type while the session is loading.
    input_value = staged.input_value .. state.input_value,
  })
  return model_selection.in_use(state, staged)
end

return M
