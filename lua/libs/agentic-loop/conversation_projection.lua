local M = {}

local copy = require("nefor.json_copy").copy

function M.new()
  local conversation_id = nil
  local sequence = 0
  local context = { messages = {}, tail_messages = {}, compaction = nil }

  local projection = {}

  function projection:apply_delta(delta)
    if type(delta) ~= "table" or type(delta.conversation_id) ~= "string"
        or type(delta.change) ~= "table" then
      return false
    end
    local change = delta.change
    if change.kind == "conversation_created" then
      conversation_id = delta.conversation_id
      sequence = delta.sequence or 0
      context = { messages = {}, tail_messages = {}, compaction = nil }
      return true
    end
    if conversation_id ~= nil and delta.conversation_id ~= conversation_id then
      return false
    end
    if conversation_id == nil then return false end
    if type(delta.sequence) == "number" and delta.sequence <= sequence then
      return false
    end
    sequence = delta.sequence or sequence
    if change.kind == "rewind_committed" and type(change.context) == "table" then
      context = copy(change.context)
      context.messages = context.messages or {}
      context.tail_messages = context.tail_messages or {}
      return true
    end
    if change.kind == "message_completed" or change.kind == "message_interrupted" then
      for _, message in ipairs(change.context_messages or {}) do
        local item = copy(message)
        context.messages[#context.messages + 1] = item
        if context.history_length then context.history_length = context.history_length + 1 end
        context.tail_messages[#context.tail_messages + 1] = copy(message)
      end
    end
    if change.context_message_updates then
      local by_id = {}
      for _, message in ipairs(change.context_message_updates) do by_id[message.id] = message end
      for _, list in ipairs({ context.messages, context.tail_messages }) do
        for i, message in ipairs(list) do
          if by_id[message.id] then list[i] = copy(by_id[message.id]) end
        end
      end
    end
    return true
  end

  function projection:apply_snapshot(snapshot)
    if type(snapshot) ~= "table" or snapshot.found ~= true
        or type(snapshot.conversation_id) ~= "string" then
      return false
    end
    if conversation_id ~= nil and snapshot.conversation_id ~= conversation_id then
      return false
    end
    conversation_id = snapshot.conversation_id
    sequence = snapshot.sequence or sequence
    context = copy(snapshot.context or {})
    context.messages = context.messages or {}
    context.tail_messages = context.tail_messages or {}
    return true
  end

  function projection:id() return conversation_id end
  function projection:sequence() return sequence end
  function projection:context() return copy(context) end
  function projection:history_length() return context.history_length or #context.messages end
  function projection:history() return copy(context.messages) end
  function projection:compaction() return copy(context.compaction) end

  function projection:reset()
    conversation_id = nil
    sequence = 0
    context = { messages = {}, tail_messages = {}, compaction = nil }
  end

  return projection
end

return M
