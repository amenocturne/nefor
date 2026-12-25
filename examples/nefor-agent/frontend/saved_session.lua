-- What the chat shows of a saved session. The recorder has read the session's rows; this
-- picks those the chat needs, for one `saved_conversation` message (chat/opening.lua).
local event = require("core.event")
local conversation = require("frontend.chat.conversation")
local messages = require("frontend.chat.opening_messages")

local M = {}

local SCREEN = "nefor-tui"

function M.prepare(rows, session_id)
  local heard = {}
  for _, row in ipairs(rows) do
    local was_heard = row.origin == "step" and (row.target == nil or row.target == SCREEN)
    if was_heard and conversation.saved_kinds[event.kind(row)] then heard[#heard + 1] = event.decode(row).body end
  end
  return { kind = messages.saved_conversation, session_id = session_id, messages = heard }
end

return M
