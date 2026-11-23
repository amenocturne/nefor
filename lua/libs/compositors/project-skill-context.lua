local M = {}

function M.new(conversations, notice_for_root, append)
  return function(conversation_id, root)
    local conversation = conversations:conversation(conversation_id)
    if not conversation or conversation.status ~= "active" then return end
    local prefix = ("project-skill:%d:%s:%d:%s:"):format(#conversation_id, conversation_id, #root, root)
    for _, message in ipairs(conversation.messages) do
      if message.id:sub(1, #prefix) == prefix then return end
    end
    local text = notice_for_root(root)
    if not text then return end

    -- Same-head dispatches can precede the recorded facts in the same bus
    -- batch. Stable IDs coalesce them; a rewind before entry can record anew.
    local message_id = prefix .. table.concat(conversation.history_head, ".")
    local function fact(kind, fields)
      fields.kind = kind
      fields.event_id = message_id .. ":" .. kind
      fields.conversation_id = conversation_id
      fields.message_id = message_id
      append(fields)
    end
    fact("message_started", { role = "system", visibility = "diagnostic" })
    fact("content_chunk_appended", { chunk = { kind = "text", data = text } })
    fact("message_completed", {})
  end
end

return M
