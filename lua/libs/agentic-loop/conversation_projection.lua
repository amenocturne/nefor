local M = {}

local store_factory = require("libs.conversation-manager")
local canonical = require("libs.conversation-manager.projection")
local copy = require("nefor.json_copy").copy
local completed_text = require("nefor.completed_text_projection")

function M.new()
  local store = store_factory.new()
  local rewinds = {}
  local tool_text = {}
  local conversation_id = nil
  local sequence = 0
  local messages = {}

  local projection = {}

  -- Replay and live delivery both carry the recorded facts. The store is local
  -- to this lead; the manager still decides which facts are accepted.
  function projection:apply_recorded(event, expected_id, historical)
    if type(event) ~= "table" or type(event.conversation_id) ~= "string" then return end
    local id = event.conversation_id
    if not store:peek(id) and id ~= expected_id then
      if event.kind ~= "created" or type(event.provenance) ~= "table"
          or event.provenance.surface ~= "lead" then return end
    end
    local folded, err, duplicate = store:apply_recorded(event)
    if folded and not duplicate then
      if event.kind == "rewind_committed" then rewinds[id] = event.sequence end
      if not historical and id == (conversation_id or expected_id) then
        local bodies = canonical.capture_tool_text(folded, event)
        if bodies then tool_text[event.sequence] = bodies end
      end
    end
    return err
  end

  function projection:apply_delta(delta)
    if type(delta) ~= "table" or type(delta.conversation_id) ~= "string"
        or type(delta.change) ~= "table" or type(delta.sequence) ~= "number" then
      return false
    end
    local change = delta.change
    if change.kind == "conversation_created" then
      if conversation_id ~= nil then return false end
      conversation_id = delta.conversation_id
      sequence = delta.sequence
      messages = {}
      return true
    end
    if delta.conversation_id ~= conversation_id or delta.sequence <= sequence then return false end
    local consumed
    change, consumed = canonical.resolve_tool_text(change, tool_text[delta.sequence])
    if not change then return false end
    if change.kind == "rewind_committed" then
      local folded = store:peek(conversation_id)
      if not folded or folded.last_sequence ~= delta.sequence
          or rewinds[conversation_id] ~= delta.sequence then return false end
      messages = canonical.context(folded, { view = "history" }).messages
    elseif change.kind == "message_completed" or change.kind == "message_interrupted" then
      change = completed_text.decode(change)
      for _, message in ipairs(change.context_messages or {}) do
        messages[#messages + 1] = copy(message)
      end
    end
    if change.context_message_updates then
      local by_id = {}
      for _, message in ipairs(change.context_message_updates) do by_id[message.id] = message end
      for i, message in ipairs(messages) do
        if by_id[message.id] then messages[i] = copy(by_id[message.id]) end
      end
    end
    canonical.retire_tool_text(tool_text, delta.sequence, consumed)
    sequence = delta.sequence
    return true, change
  end

  function projection:apply_snapshot(snapshot, resume)
    if type(snapshot) ~= "table" or snapshot.found ~= true
        or type(snapshot.conversation_id) ~= "string" then
      return false
    end
    if not resume then return snapshot.conversation_id == conversation_id end
    local folded = store:peek(snapshot.conversation_id)
    if not folded or type(snapshot.context) ~= "table"
        or folded.last_sequence ~= snapshot.context.watermark then return false end
    conversation_id = folded.id
    sequence = folded.last_sequence
    messages = canonical.context(folded, { view = "history" }).messages
    return true
  end

  function projection:folded(id) return store:peek(id) end
  function projection:id() return conversation_id end
  function projection:sequence() return sequence end
  function projection:history_length() return #messages end
  function projection:history() return copy(messages) end

  function projection:reset()
    store = store_factory.new()
    rewinds = {}
    tool_text = {}
    conversation_id = nil
    sequence = 0
    messages = {}
  end

  return projection
end

return M
