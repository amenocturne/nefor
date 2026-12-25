-- The conversations of agents in workflows, for an actor that needs them: a table that the
-- actor owns and fills from what it reads on the bus. Nobody else sees it, and nobody numbers
-- the messages: everybody reads the bus in the same order, so every copy is the same.
--
--   conversation.opened      a new conversation, with its system prompt
--   provider invoke          what is said to the model: only what is new
--   conversation.added       the same, but the model isn't asked
--   provider event           the model's answer, once it is complete
--   provider cancel          what the model had said when it was stopped
--   provider compact         the older part is to become shorter. The provider answers with the
--                            event `compacted`, and then has a checkpoint for that part
--   workflow.ended           nobody goes on with the conversations of its agents
--
-- A message has a `role`, a `content`, the `tool_calls` of an answer, and the `tool_call_id`
-- of a tool's result. That is what a provider's client takes. One with `until_compacted` is
-- about how full the conversation is, and after a compaction it isn't true any more.
local action = require("nefor.action_protocol")
local context_usage = require("nefor.context_usage")
local conversation = require("nefor.conversation_protocol")
local image_media = require("nefor.image_media")
local lead = require("nefor.agentic_loop_protocol")
local provider = require("nefor.provider_protocol")

local M = {}

function M.new()
  return {
    -- By id. `covered` is how many messages from the beginning a checkpoint stands for:
    --   run_id      the workflow of its agent
    --   messages    all of them, also those that a checkpoint stands for
    --   request_id  what the model is asked now
    --   compacting  { request_id, covered } while the provider makes a checkpoint
    --   compacted   { checkpoint, covered }, of the last compaction
    --   used        how many tokens there were with the last answer. Nothing before the first
    --               one, and after a compaction before the next one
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
  histories.conversations[body.conversation_id] = { run_id = body.run_id, messages = messages }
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
  history.request_id = body.request_id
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
local ends = {}

function ends.completed(history, body)
  if history.request_id ~= body.request_id then return end
  history.request_id = nil
  history.used = context_usage.total(body.latest_response_usage) or history.used
  table.insert(history.messages, with_readable_calls(body.message))
end

function ends.compacted(history, body)
  local asked = history.compacting
  if not asked or asked.request_id ~= body.request_id then return end
  history.compacting, history.used = nil, nil
  history.compacted = { checkpoint = body.checkpoint, covered = asked.covered }
end

on[provider.event.kind] = function(histories, body)
  local history = histories.conversations[body.conversation_id]
  if history and ends[body.event] then ends[body.event](history, body) end
end

on[provider.cancel.kind] = function(histories, body)
  local history = histories.conversations[body.conversation_id]
  if not history then return end
  local compacting = history.compacting
  if compacting and compacting.request_id == body.request_id then history.compacting = nil end
  if not body.partial or history.request_id ~= body.request_id then return end
  history.request_id = nil
  table.insert(history.messages, body.partial)
end

-- A session has the bytes of a picture once, in the answer to whoever read the file. The
-- messages only name it.
on[action.result.kind] = function(histories, body)
  if body.image_occurrence then histories.images[body.image_occurrence] = body.output.data end
end

-- See a message of the bus. It isn't changed.
function M.observe(histories, body)
  if on[body.kind] then on[body.kind](histories, body) end
end

function M.has(histories, conversation_id) return histories.conversations[conversation_id] ~= nil end

-- How many tokens a conversation had with the last answer, if that is known.
function M.used(histories, conversation_id)
  local history = histories.conversations[conversation_id]
  return history and history.used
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
  local messages, problem = readable(histories, history, count)
  if not messages then return nil, problem end
  local compacted = history.compacted
  return { messages = messages, compaction = compacted,
    short_messages = compacted and next_to_checkpoint(messages, compacted.covered) }
end

return M
