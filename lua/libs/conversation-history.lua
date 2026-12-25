-- The conversations of agents in workflows, for an actor that needs them: a table that the
-- actor owns and fills from what it reads on the bus. Nobody else sees it, and nobody numbers
-- the messages: everybody reads the bus in the same order, so every copy is the same.
--
--   conversation.opened      a new conversation, with its system prompt
--   provider invoke          what is said to the model: only what is new
--   provider event           the model's answer, once it is complete
--   provider cancel          what the model had said when it was stopped
--   conversation.closed      nobody goes on with it
--
-- A message has a `role`, a `content`, the `tool_calls` of an answer, and the `tool_call_id`
-- of a tool's result. That is what a provider's client takes.
local action = require("nefor.action_protocol")
local conversation = require("nefor.conversation_protocol")
local image_media = require("nefor.image_media")
local provider = require("nefor.provider_protocol")

local M = {}

function M.new()
  return {
    conversations = {}, -- by id: { messages, request_id }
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
  histories.conversations[body.conversation_id] = { messages = messages, request_id = nil }
end

on[conversation.closed.kind] = function(histories, body)
  histories.conversations[body.conversation_id] = nil
end

on[provider.generate.kind] = function(histories, body)
  local history = histories.conversations[body.conversation_id]
  if not history then return end
  history.request_id = body.request_id
  table.move(body.messages, 1, #body.messages, #history.messages + 1, history.messages)
end

-- A request ends once, with the answer or with a cancel. When both are on their way at the
-- same time, the first one on the bus counts.
local function ends(histories, body, answer)
  local history = histories.conversations[body.conversation_id]
  if not history or history.request_id ~= body.request_id then return end
  history.request_id = nil
  table.insert(history.messages, with_readable_calls(answer))
end

on[provider.cancel.kind] = function(histories, body)
  if body.partial then ends(histories, body, body.partial) end
end

on[provider.event.kind] = function(histories, body)
  if body.event == "completed" then ends(histories, body, body.message) end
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

-- Everything said so far in a conversation, or nil and why not.
function M.messages(histories, conversation_id)
  local history = histories.conversations[conversation_id]
  if not history then return nil, { code = "conversation_not_found" } end
  local messages = {}
  for i, message in ipairs(history.messages) do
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

return M
