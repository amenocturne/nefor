-- What the chat shows of a saved session. The recorder has read the session's rows; this
-- picks those the chat needs, for one `saved_conversation` message (chat/opening.lua). Tool
-- output and provider traffic stay out.

local event = require("core.event")
local conversation = require("nefor.conversation_protocol")
local chat = require("nefor.chat_protocol")
local messages = require("frontend.chat.opening_messages")

local M = {}

local SCREEN = "nefor-tui"

function M.prepare(rows, session_id)
  local prepared = {
    kind = messages.saved_conversation, session_id = session_id,
    rows = {}, has_workflow_results = false, instruction_files = {},
  }
  local shown = {
    [conversation.fact_recorded.kind] = function(body) table.insert(prepared.rows, body) end,
    [chat.graph_result_appended.kind] = function(body)
      table.insert(prepared.rows, body)
      prepared.has_workflow_results = true
    end,
    [chat.instruction_notice.kind] = function(body) table.insert(prepared.instruction_files, body) end,
  }
  for _, row in ipairs(rows) do
    local show = shown[event.kind(row)]
    if show and row.origin == "step" and (row.target == nil or row.target == SCREEN) then
      show(event.decode(row).body)
    end
  end
  return prepared
end

return M
