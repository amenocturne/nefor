-- The tool results the open inspector shows. A run's records say which result a
-- model read, not its text, so the text is asked for when it comes into view:
--
--   the inspector shows a result ──> tool_result_request ──> conversation-manager
--   the text, or why there is none <── tool_result_reply <──┘
--
-- The popup keeps the answers (`popup.tool_results`), so they go away with it.
-- A change in that conversation can make an answer wrong; it is then asked again.
local protocol = require("nefor.conversation_protocol")
local inspector_state = require("frontend.chat.inspector_state")
local popups = require("frontend.chat.popups")
local common = require("frontend.chat.common")
local merge = common.shallow_merge
local uuid = require("core.envelope").uuid_lite

local M = { timeout_kind = "chat.inspector.tool_result_timeout" }

local function request_result(ref, effects, timeout_ms)
  local request = protocol.tool_result_request {
    request_id = "chat-inspector-" .. uuid(),
    conversation_id = ref.conversation_id,
    tool_call_id = ref.tool_call_id,
  }
  effects[#effects + 1] = common.publish(request)
  effects[#effects + 1] = { kind = "dispatch_after", delay_ms = timeout_ms, body = {
    kind = M.timeout_kind, request_id = request.request_id,
    conversation_id = ref.conversation_id, tool_call_id = ref.tool_call_id,
  } }
  return { status = "pending", request = request }
end

local CAN_CHANGE_RESULTS = {
  conversation_created = true, rewind_committed = true, message_started = true, message_completed = true,
  message_interrupted = true, tool_exchange_started = true, tool_call_completed = true,
  tool_result_recorded = true, tool_error_recorded = true,
}

local function change_in(msg)
  if msg.kind ~= protocol.projection_delta.kind then return nil end
  return CAN_CHANGE_RESULTS[msg.change.kind] and msg.change or nil
end

-- Whether a change of its conversation can make this answer wrong, or a missing
-- one available.
local function affected(change, ref, cached)
  local kind = change.kind
  local in_flight = cached.request ~= nil
  if kind == "rewind_committed" then return true end
  if kind == "conversation_created" then return in_flight or cached.code == "conversation_not_found" end
  local exchange = change.exchange or {}
  if kind == "tool_exchange_started" then return exchange.tool_call_id == ref.tool_call_id end
  if kind == "tool_call_completed" then
    return exchange.tool_call_id == ref.tool_call_id or change.previous_tool_call_id == ref.tool_call_id
  end
  if in_flight or cached.code == "tool_result_not_settled" then
    for _, call_id in ipairs(change.tool_result_ready_ids or {}) do
      if call_id == ref.tool_call_id then return true end
    end
  end
  local message = change.message
  if type(message) ~= "table" then return false end
  if kind == "message_started" then
    return message.role == "tool" and message.visibility ~= "discarded" and message.tool_call_id == ref.tool_call_id
  end
  if kind == "message_completed" or kind == "message_interrupted" then
    if message.visibility ~= "discarded" then return false end
    if message.role == "tool" then return message.tool_call_id == ref.tool_call_id end
    for _, call in ipairs(message.tool_calls or {}) do
      if call.id == ref.tool_call_id then return true end
    end
  end
  return false
end

-- After every message: ask for the results that came into view, forget those that
-- left it, and ask again for those `msg` changed. Adds the questions to `effects`.
function M.reconcile(previous, state, effects, msg)
  local popup = state.popup
  if not popup or popup.variant ~= "node_inspector" then return state end
  local change = change_in(msg)
  if not change and previous.popup == popup and previous.expanded_details == state.expanded_details
      and previous.runs == state.runs then return state end

  local current = popup.tool_results or {}
  local visible = {}
  local changed = false
  local _, refs = popups.view(state)
  for _, ref in ipairs(refs) do
    local key = inspector_state.result_key(ref)
    if not key or visible[key] then goto continue end
    local cached = current[key]
    if not cached then
      visible[key] = request_result(ref, effects, state.inspector_result_timeout_ms)
    elseif change and msg.conversation_id == ref.conversation_id and affected(change, ref, cached) then
      -- Hide invalidated text immediately. Coalesce facts during a request:
      -- neither a stale reply nor its timeout may settle the invalidated row.
      if cached.request then
        visible[key] = cached.status == "refreshing" and cached or merge(cached, { status = "refreshing" })
      else
        visible[key] = request_result(ref, effects, state.inspector_result_timeout_ms)
      end
    else
      visible[key] = cached
    end
    changed = changed or visible[key] ~= cached
    ::continue::
  end
  for key in pairs(current) do
    if not visible[key] then changed = true; break end
  end
  if not changed then return state end
  return merge(state, { popup = merge(popup, { tool_results = visible }) })
end

-- An answer or a timeout, if the inspector still waits for it.
local function settle(msg, state, outcome)
  local popup = state.popup
  if not popup or popup.variant ~= "node_inspector" then return state, {} end
  for key, row in pairs(popup.tool_results or {}) do
    local request = row.request
    if request and request.request_id == msg.request_id and request.conversation_id == msg.conversation_id
        and request.tool_call_id == msg.tool_call_id then
      local effects = {}
      if row.status == "refreshing" then outcome = request_result(request, effects, state.inspector_result_timeout_ms) end
      return merge(state, { popup = merge(popup, {
        tool_results = merge(popup.tool_results, { [key] = outcome }),
      }) }), effects
    end
  end
  return state, {}
end

function M.reply(msg, state)
  if msg.error then return settle(msg, state, { status = "error", code = msg.error.code }) end
  return settle(msg, state, { status = "ready", text = msg.text,
    full_tool_output_unavailable = msg.full_tool_output_unavailable })
end

function M.timeout(msg, state)
  return settle(msg, state, { status = "error", code = "lookup_timed_out" })
end

return M
