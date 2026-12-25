-- The conversations of agents, for an actor that needs them: a table that the actor owns and
-- fills from what it reads on the bus, and from the rows of a saved session. Nobody else sees
-- it, and nobody numbers the messages: everybody reads the bus in the same order, so every copy
-- is the same.
--
--   conversation.opened      a new conversation, with its system prompt
--   provider invoke          what is said to the model: only what is new
--   conversation.added       the same, but the model isn't asked
--   provider event           the model's answer, once it is complete, or what it had said of
--                            it when it failed
--   provider cancel          what the model had said when it was stopped
--   tool invoke, and the     a call that waits for the user to allow it
--   gate's question
--   provider compact         the older part is to become shorter. The provider answers with the
--                            event `compacted`, and then has a checkpoint for that part
--   conversation.rewound     a person went back: what came later is gone
--   workflow.ended           nobody goes on with the conversations of its agents
--   sessions.session_start   a saved session goes on. No workflow does, and what the lead's
--                            model or its tools were doing has ended without a word
--
-- A message has a `role`, a `content`, the `tool_calls` of an answer, and the `tool_call_id`
-- of a tool's result. That is what a provider's client takes. One with `until_compacted` is
-- about how full the conversation is, and after a compaction it isn't true any more.
local action = require("nefor.action_protocol")
local answer_so_far = require("nefor.answer_so_far")
local approval = require("nefor.approval_protocol")
local context_usage = require("nefor.context_usage")
local conversation = require("nefor.conversation_protocol")
local image_media = require("nefor.image_media")
local lead = require("nefor.lead_protocol")
local provider = require("nefor.provider_protocol")
local session = require("nefor.session_protocol")
local tool = require("nefor.tool_protocol")

-- Stands for an answer of which there is nothing yet: some services refuse one without text.
local NO_TEXT = "[interrupted]"

local M = {}

function M.new()
  return {
    -- By id. `covered` is how many messages from the beginning a checkpoint stands for:
    --   run_id, principal   the run of its agent, and whether that is the "lead"
    --   messages            all of them, also those that a checkpoint stands for
    --   request_id          what the model is asked now, …
    --   said                … and the answer so far (nefor.answer_so_far)
    --   requests            the calls of the last answer that were made: its id, by that of the
    --                       request
    --   asked               those of them that the user was asked about and hasn't answered, by id
    --   compacting          { request_id, covered } while the provider makes a checkpoint
    --   compactions         { checkpoint, covered } of each. The last one counts
    --   measured            how full it was, each time that this changed: { length, used } with
    --                       the number of messages then, and the tokens, once they are known.
    --                       After a compaction nobody knows them before the next answer
    conversations = {},
    images = {},        -- the bytes of the pictures that tools have read, by their name
  }
end

local function with(value, field, other)
  local copy = {}
  for key, old in pairs(value) do copy[key] = old end
  copy[field] = other
  return copy
end

-- A service refuses a conversation with a call whose arguments aren't a JSON object. The
-- model still has to see what it wrote.
local function with_readable_calls(message)
  local calls = nefor.json.mark_array({})
  for i, call in ipairs(message.tool_calls or {}) do
    local arguments = call.arguments
    local readable = type(arguments) == "table" and not nefor.json.is_array(arguments)
    calls[i] = readable and call or with(call, "arguments", { not_a_json_object = arguments })
  end
  return #calls > 0 and with(message, "tool_calls", calls) or message
end

local on = {}

on[conversation.opened.kind] = function(histories, body)
  local messages = {}
  if body.system ~= "" then messages[1] = { role = "system", content = body.system } end
  histories.conversations[body.conversation_id] = { run_id = body.run_id, principal = body.principal,
    messages = messages, said = answer_so_far.new(), requests = {}, asked = {}, compactions = {}, measured = {} }
end

on[lead.workflow_ended.kind] = function(histories, body)
  for id, history in pairs(histories.conversations) do
    if history.run_id == body.run_id then histories.conversations[id] = nil end
  end
end

local function append(history, messages)
  table.move(messages, 1, #messages, #history.messages + 1, history.messages)
end

on[conversation.added.kind] = function(histories, body)
  local history = histories.conversations[body.conversation_id]
  if history then append(history, body.messages) end
end

on[provider.generate.kind] = function(histories, body)
  local history = histories.conversations[body.conversation_id]
  if not history then return end
  history.request_id, history.said = body.request_id, answer_so_far.new()
  append(history, body.messages)
end

-- When the last answer has calls, their results are still to come, and they have to follow
-- it. So that answer stays as it is.
on[provider.compact.kind] = function(histories, body)
  local history = histories.conversations[body.conversation_id]
  if not history then return end
  local last = history.messages[#history.messages]
  local waits = last and #(last.tool_calls or {}) > 0
  history.compacting = { request_id = body.request_id, covered = #history.messages - (waits and 1 or 0) }
end

-- A request and a compaction end once, with what the provider says or with a cancel. When both
-- are on their way at the same time, the first one on the bus counts.
local on_event = {}

function on_event.text_delta(history, body)
  if history.request_id == body.request_id then answer_so_far.says(history.said, body.text) end
end

function on_event.retry(history, body)
  if history.request_id == body.request_id then answer_so_far.breaks_off(history.said) end
end

local function end_request(history, answer)
  history.request_id, history.said = nil, answer_so_far.new()
  history.requests, history.asked = {}, {}
  table.insert(history.messages, answer)
end

function on_event.completed(history, body)
  if history.request_id ~= body.request_id then return end
  end_request(history, with_readable_calls(body.message))
  local used = context_usage.total(body.latest_response_usage)
  if used then table.insert(history.measured, { length = #history.messages, used = used }) end
end

function on_event.compacted(history, body)
  local asked = history.compacting
  if not asked or asked.request_id ~= body.request_id then return end
  history.compacting = nil
  table.insert(history.compactions, { checkpoint = body.checkpoint, covered = asked.covered })
  table.insert(history.measured, { length = asked.covered })
end

-- What the model had said stays, since the user has read it. A model that hadn't said anything
-- leaves no answer.
function on_event.failed(history, body)
  if history.request_id == body.request_id then
    local said = answer_so_far.text(history.said)
    if said ~= "" then
      end_request(history, { role = "assistant", content = said })
    else
      history.request_id = nil
    end
  end
  local compacting = history.compacting
  if compacting and compacting.request_id == body.request_id then history.compacting = nil end
end

on[provider.event.kind] = function(histories, body)
  local history = histories.conversations[body.conversation_id]
  if history and on_event[body.event] then on_event[body.event](history, body) end
end

on[provider.cancel.kind] = function(histories, body)
  local history = histories.conversations[body.conversation_id]
  if not history then return end
  local compacting = history.compacting
  if compacting and compacting.request_id == body.request_id then history.compacting = nil end
  if body.partial and history.request_id == body.request_id then end_request(history, body.partial) end
end

-- === Calls that wait for the user ===

local function call_is_made(histories, body)
  local by = body.invocation or {}
  local history = histories.conversations[by.conversation_id]
  if history and by.tool_call_id then history.requests[body.id] = by.tool_call_id end
end

-- The question names only the request.
local function set_asked(histories, body, is_asked)
  for _, history in pairs(histories.conversations) do
    local call_id = history.requests[body.id]
    if call_id then history.asked[call_id] = is_asked or nil end
  end
end

on[approval.gate_permission_requested.kind] = function(histories, body) set_asked(histories, body, true) end
-- When nobody needs an answer any more, the gate takes the question back and never runs the call.
on[approval.permission_decided.kind] = function(histories, body) set_asked(histories, body, false) end

-- === Going back ===

-- A person goes back to an earlier prompt. `keep` messages stay of the `length` that the person
-- saw. Something can come up between the click and this message. Then it doesn't count, since
-- the person didn't know of that.
local function can_rewind(history, body)
  return not history.request_id and not history.compacting and #history.messages == body.length
end

local function up_to(list, field, keep)
  local kept = {}
  for _, item in ipairs(list) do
    if item[field] <= keep then kept[#kept + 1] = item end
  end
  return kept
end

on[conversation.rewound.kind] = function(histories, body)
  local history = histories.conversations[body.conversation_id]
  if not history or not can_rewind(history, body) then return end
  history.messages = table.move(history.messages, 1, body.keep, 1, {})
  history.compactions = up_to(history.compactions, "covered", body.keep)
  history.measured = up_to(history.measured, "length", body.keep)
end

-- === A session that is opened again ===

-- Every call must have a result, and the results come right after the answer with the calls.
local function give_missing_results(history)
  local messages, last_answer = history.messages, 0
  for i, message in ipairs(messages) do
    if message.role == "assistant" then last_answer = i end
  end
  local place, has_result = last_answer + 1, {}
  while messages[place] and messages[place].role == "tool" do
    has_result[messages[place].tool_call_id] = true
    place = place + 1
  end
  for _, call in ipairs(messages[last_answer] and messages[last_answer].tool_calls or {}) do
    if not has_result[call.id] then
      table.insert(messages, place, { role = "tool", tool_call_id = call.id, tool_name = call.name,
        content = history.asked[call.id] and tool.NOT_ALLOWED_YET or tool.CUT_OFF })
      place = place + 1
    end
  end
end

-- The nefor that saved the session can have been killed at any moment.
on[session.session_start.kind] = function(histories)
  for id, history in pairs(histories.conversations) do
    if history.principal ~= "lead" then
      histories.conversations[id] = nil
    else
      history.compacting = nil
      if history.request_id then
        local said = answer_so_far.text(history.said)
        end_request(history, { role = "assistant", content = said ~= "" and said or NO_TEXT })
      end
      give_missing_results(history)
    end
  end
end

-- A session has the bytes of a picture once, in the answer to whoever read the file. The
-- messages only name it.
on[action.result.kind] = function(histories, body)
  if body.image_occurrence then histories.images[body.image_occurrence] = body.output.data end
end

-- See a message of the bus. It isn't changed.
function M.observe(histories, body)
  if on[body.kind] then return on[body.kind](histories, body) end
  -- A call goes to a gate, whose name is the first part of the kind.
  if tool.has_addressed_kind(body.kind, tool.invoke) then call_is_made(histories, body) end
end

function M.has(histories, conversation_id) return histories.conversations[conversation_id] ~= nil end

-- How many tokens a conversation had with the last answer, if that is known.
function M.used(histories, conversation_id)
  local history = histories.conversations[conversation_id]
  local last = history and history.measured[#history.measured]
  return last and last.used
end

-- The first `count` messages, with the bytes of their pictures.
local function readable(histories, history, count)
  local messages = {}
  for i = 1, count do
    local message = history.messages[i]
    messages[i] = message
    local picture = message.content
    if image_media.is_image_reference(picture) then
      local data = histories.images[picture.occurrence]
      if not data then return nil, { code = "missing_image_occurrence" } end
      messages[i] = with(message, "content",
        { type = "media", media_type = picture.media_type, filename = picture.filename, data = data })
    end
  end
  return messages
end

local NOTHING_TO_COMPACT = { code = "nothing_to_compact",
  message = "There is nothing to compact: nothing was said yet, or nothing since the last time." }

-- Whether anything was said between two places.
local function has_news(history, after, last)
  for i = after + 1, last do
    if history.messages[i].role ~= "system" then return true end
  end
  return false
end

-- What a model reads next to a checkpoint: what came after it, and from before what it has to
-- keep to, such as its instructions.
local function next_to_checkpoint(messages, covered)
  local short = {}
  for i, message in ipairs(messages) do
    if i > covered or message.role == "system" and not message.until_compacted then short[#short + 1] = message end
  end
  return short
end

-- A conversation as its model can read it, or nil and why not:
--
--   messages          everything said so far, or, when asked for what is `to_compact`, only the
--                     part that the provider makes a checkpoint of now
--   compaction        the last one, with its `checkpoint`, if there was one
--   short_messages    what to say next to that checkpoint, instead of `messages`
function M.context(histories, conversation_id, to_compact)
  local history = histories.conversations[conversation_id]
  if not history then return nil, { code = "conversation_not_found" } end
  local count = to_compact and history.compacting.covered or #history.messages
  local compacted = history.compactions[#history.compactions]
  if to_compact and not has_news(history, compacted and compacted.covered or 0, count) then
    return nil, NOTHING_TO_COMPACT
  end
  local messages, problem = readable(histories, history, count)
  if not messages then return nil, problem end
  return { messages = messages, compaction = compacted,
    short_messages = compacted and next_to_checkpoint(messages, compacted.covered) }
end

return M
