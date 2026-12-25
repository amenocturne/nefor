-- The tool gate's questions: may this call run? One is on screen at a time, as a popup, and the
-- others wait in `state.popup_queue`.
--
-- The popup takes the keys, so what somebody is typing would answer it. While they type, a
-- question waits too, until they pause.
--
-- It stays on screen until it is answered or withdrawn. A popup that opens meanwhile waits in
-- `state.popups_behind` and is shown after it.
local approval_protocol = require("nefor.approval_protocol")
local clock = require("frontend.chat.clock")
local common = require("frontend.chat.common")
local with = common.with
local NONE = common.NONE

local M = { pause_kind = "chat.typing_paused" }

local PAUSE_MS = 1000

local function is_question(popup)
  return popup ~= nil and popup.variant == "tool_permission"
end

function M.on_screen(state) return is_question(state.popup) end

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
  return M.show(nil, with(state, { popup_queue = common.appended(state.popup_queue, question) }))
end

local function next_question(state)
  local queue = { table.unpack(state.popup_queue) }
  local question = table.remove(queue, 1)
  return with(state, { popup = question or NONE, popup_queue = queue })
end

-- Show a question that waits, now or when the pause is long enough.
function M.show(_msg, state)
  if #state.popup_queue == 0 or is_question(state.popup) then return state, {} end
  local left = (state.last_typed_ms or 0) + PAUSE_MS - clock.now_ms()
  if left > 0 then return state, { common.later(left, { kind = M.pause_kind }) } end
  return next_question(state), {}
end

-- The user pressed a key that isn't an answer.
function M.typed(state)
  return is_question(state.popup) and state or with(state, { last_typed_ms = clock.now_ms() })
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

-- `after` is the chat after a message, `before` the chat before it. A question that was on
-- screen stays there, whatever popup the message opened.
function M.keep(before, after)
  if is_question(before.popup) and after.popup and not is_question(after.popup) then
    return with(after, {
      popup = before.popup, popups_behind = common.appended(after.popups_behind, after.popup),
    })
  end
  if after.popup or #after.popups_behind == 0 then return after end
  local behind = { table.unpack(after.popups_behind) }
  return with(after, { popup = table.remove(behind, 1), popups_behind = behind })
end

return M
