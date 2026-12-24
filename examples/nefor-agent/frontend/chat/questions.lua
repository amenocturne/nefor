-- The tool gate's questions: may this call run? One is on screen at a time, as a popup, and the
-- others wait in `state.popup_queue`.
local approval_protocol = require("nefor.approval_protocol")
local common = require("frontend.chat.common")
local with = common.with
local NONE = common.NONE

local M = {}

local function is_question(popup)
  return popup ~= nil and popup.variant == "tool_permission"
end

-- One per line. Nested tables are left out; most tools have none, and they would fill the
-- popup.
local function arguments_text(arguments)
  local lines = {}
  for _, name in ipairs(common.sorted_keys(arguments)) do
    local value = arguments[name]
    if type(value) == "table" then value = "{...}"
    elseif type(value) == "string" then value = ("%q"):format(value) end
    lines[#lines + 1] = name .. " = " .. tostring(value)
  end
  return #lines > 0 and table.concat(lines, "\n") or "{}"
end

function M.asked(msg, state)
  local body = arguments_text(msg.args)
  -- Why the gate asks, for example which nodes of a workflow could not be shown to be safe.
  if msg.reason then body = msg.reason .. "\n\n" .. body end
  local question = { variant = "tool_permission", id = msg.id, tool = msg.tool, body = body }
  if not is_question(state.popup) then return with(state, { popup = question }), {} end
  return with(state, { popup_queue = common.appended(state.popup_queue, question) }), {}
end

local function next_question(state)
  local queue = { table.unpack(state.popup_queue) }
  local question = table.remove(queue, 1)
  return with(state, { popup = question or NONE, popup_queue = queue })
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
  return with(state, { popup_queue = queue }), {}
end

return M
