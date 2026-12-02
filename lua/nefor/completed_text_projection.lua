local chat_text = require("nefor.chat_text")
local copy = require("nefor.json_copy").copy

local M = {}

local function plain_chunks(message, texts)
  local chunks = message.chunks
  if type(chunks) ~= "table" or #chunks == 0 then return false end
  for i, chunk in ipairs(chunks) do
    if type(chunk) ~= "table" or chunk.kind ~= "text" or type(chunk.data) ~= "string" then return false end
    if texts then texts[i] = chunk.data end
  end
  return true
end

local function plain_message(message)
  return type(message) == "table" and message.status == "completed"
    and (message.role == "assistant" or message.role == "user" or message.role == "system")
    and message.authored_prompt == nil and message.tool_call_id == nil
    and message.tool_exchange_id == nil and message.tool_name == nil
    and message.reasoning == "" and type(message.structured) == "table" and next(message.structured) == nil
    and type(message.tool_calls) == "table" and next(message.tool_calls) == nil
end

local function shallow_copy(record)
  local result = {}
  for key, value in pairs(record) do result[key] = value end
  return result
end

-- Only the manager calls this, on its own projected message before building
-- the identical singleton context view. Arbitrary full deltas are not packed.
function M.encode_message(message)
  if not plain_message(message) or not plain_chunks(message) then return nil end
  local compact = shallow_copy(message)
  compact.text, compact.content, compact.display_text = nil, nil, nil
  return compact
end

function M.decode(change)
  local compact = change.completed_text_message
  if compact == nil then return change end
  local texts = {}
  assert(change.kind == "message_completed" and change.message == nil and change.context_messages == nil
    and plain_message(compact) and compact.text == nil and compact.content == nil and compact.display_text == nil
    and plain_chunks(compact, texts), "invalid completed_text_message projection")
  local message = shallow_copy(compact)
  local text = table.concat(texts)
  message.text, message.content = text, text
  message.display_text = chat_text.display_text(message)
  local full = shallow_copy(change)
  full.completed_text_message = nil
  full.message, full.context_messages = message, { copy(message) }
  return full
end

return M
