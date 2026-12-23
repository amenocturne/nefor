-- The tool gate's questions: may this call run? One is on screen at a time, as a
-- popup, and the others wait in `state.popup_queue`.

local approval_protocol = require("nefor.approval_protocol")
local common = require("frontend.chat.common")
local chat_format = require("frontend.chat.chat_format")
local shallow_merge = common.shallow_merge
local NIL_SENTINEL = common.NIL_SENTINEL

local M = {}

local function is_question(popup)
  return popup ~= nil and popup.variant == "tool_permission"
end

local function call_text(msg)
  if msg.input_pretty ~= nil then return tostring(msg.input_pretty) end
  if type(msg.args) == "table" then return chat_format.format_args(msg.args) end
  return msg.args ~= nil and tostring(msg.args) or ""
end

function M.asked(msg, state)
  local body = call_text(msg)
  -- The gate says why it is asking (for example which nodes of a workflow
  -- could not be shown to be safe).
  if msg.reason and msg.reason ~= "" then body = msg.reason .. (body ~= "" and "\n\n" .. body or "") end
  local question = { variant = "tool_permission", id = msg.id, tool = msg.tool or msg.name or "?", body = body }
  if not is_question(state.popup) then return shallow_merge(state, { popup = question }), {} end
  local queue = { table.unpack(state.popup_queue) }
  queue[#queue + 1] = question
  return shallow_merge(state, { popup_queue = queue }), {}
end

local function next_question(state)
  local queue = { table.unpack(state.popup_queue) }
  local popup = table.remove(queue, 1)
  return shallow_merge(state, { popup = popup or NIL_SENTINEL, popup_queue = queue })
end

-- Answer the question on screen.
function M.answer(state, approved)
  return next_question(state), {
    common.publish(approval_protocol.permission_decided {
      id = state.popup.id, decision = approved and "approve" or "deny",
    }),
  }
end

-- Someone else answered, or nobody needs the answer any more.
function M.closed(msg, state)
  if is_question(state.popup) and state.popup.id == msg.id then return next_question(state), {} end
  local queue = {}
  for _, question in ipairs(state.popup_queue) do
    if question.id ~= msg.id then queue[#queue + 1] = question end
  end
  return shallow_merge(state, { popup_queue = queue }), {}
end

return M
