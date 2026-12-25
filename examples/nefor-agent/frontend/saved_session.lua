-- A saved session, whose rows the recorder has read: whether it can be opened, and what the
-- chat shows of it.
local event = require("core.event")
local json_decode = require("core.json_decode")
local conversation_protocol = require("nefor.conversation_protocol")
local conversation = require("frontend.chat.conversation")
local messages = require("frontend.chat.opening_messages")

local M = {}

local SCREEN = "nefor-tui"

local function opens_the_lead(row)
  if event.kind(row) ~= conversation_protocol.opened.kind then return false end
  return json_decode.shared(row.payload).body.principal == "lead"
end

-- Nothing of what was said would show of a session without this, such as one that an earlier
-- version of nefor has saved. Returns nil and the problem.
function M.check(rows)
  for _, row in ipairs(rows) do
    if opens_the_lead(row) then return true end
  end
  return nil, "it has no conversation that this version of nefor can read"
end

-- The rows that the chat needs, as one `saved_conversation` message (chat/opening.lua).
function M.prepare(rows, session_id)
  local heard = {}
  for _, row in ipairs(rows) do
    local was_heard = row.origin == "step" and (row.target == nil or row.target == SCREEN)
    if was_heard and conversation.saved_kinds[event.kind(row)] then heard[#heard + 1] = event.decode(row).body end
  end
  return { kind = messages.saved_conversation, session_id = session_id, messages = heard }
end

return M
