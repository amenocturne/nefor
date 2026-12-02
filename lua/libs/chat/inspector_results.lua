-- Keep lookup replies only in the inspector that requested them.
local protocol = require("nefor.conversation_protocol")
local preview_state = require("libs.chat.preview_state")
local popups = require("libs.chat.popups")
local merge = require("libs.chat.common").shallow_merge
local uuid = require("core.envelope").uuid_lite

local M = { timeout_kind = "chat.inspector.tool_result_timeout" }

local function read_artifact(path)
  if type(path) ~= "string" or path == "" then
    return { status = "error", code = "no full-output file was retained" }
  end
  -- Local inspector IO, like chat history. This is a disposable file view,
  -- not another result message or a source used to reconstruct a run.
  local file, err = io.open(path, "rb")
  if not file then return { status = "error", code = err } end
  local text, failure = file:read("*a")
  file:close()
  if text == nil then return { status = "error", code = failure or "read failed" } end
  return { status = "ready", text = text }
end

local function request_result(ref, effects, timeout_ms)
  if ref.disposition == "never_model_facing" then
    if ref.artifact_error then return { status = "error", code = ref.artifact_error } end
    return read_artifact(ref.path)
  end
  local request = protocol.tool_result_request {
    request_id = "chat-inspector-" .. uuid(),
    conversation_id = ref.conversation_id,
    tool_call_id = ref.tool_call_id,
  }
  effects[#effects + 1] = { kind = "send_to", target = "engine", body = request }
  effects[#effects + 1] = { kind = "dispatch_after", delay_ms = timeout_ms, body = {
    kind = M.timeout_kind, request_id = request.request_id,
    conversation_id = ref.conversation_id, tool_call_id = ref.tool_call_id,
  } }
  return { status = "pending", request = request }
end

local function live_change(msg, state)
  if msg.kind ~= protocol.projection_delta.kind or msg.replay == true
      or (msg.session_id ~= nil and state.session_id ~= nil and msg.session_id ~= state.session_id)
      or type(msg.change) ~= "table" then return nil end
  local kind = msg.change.kind
  if kind == "conversation_created" or kind == "rewind_committed" or kind == "message_started"
      or kind == "message_completed" or kind == "message_interrupted" or kind == "tool_exchange_started"
      or kind == "tool_call_completed" or kind == "tool_result_recorded" or kind == "tool_error_recorded" then
    return msg.change
  end
end

-- Use deltas as invalidation hints, not as an alternate source of text.
-- These include MAG conversations even when lead chat has not selected them.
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

function M.reconcile(previous, state, effects, msg)
  local popup = state.popup
  if not popup or popup.variant ~= "node_inspector" or state.replay_mode then return state end
  local change = live_change(msg, state)
  if not change and previous.popup == popup and previous.expanded_details == state.expanded_details
      and previous.node_previews == state.node_previews and previous.mag_firings == state.mag_firings
      and previous.mag_arrivals == state.mag_arrivals then return state end

  local current = popup.tool_results or {}
  local visible = {}
  local changed = false
  popups.visit_inspector_results(state, function(ref)
    local key = preview_state.result_key(ref)
    if visible[key] then return end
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
  end)
  for key in pairs(current) do
    if not visible[key] then changed = true; break end
  end
  if not changed then return state end
  return merge(state, { popup = merge(popup, { tool_results = visible }) })
end

local function settle(msg, state, outcome)
  local popup = state.popup
  if state.replay_mode or not popup or popup.variant ~= "node_inspector" then return state, {} end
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
  local outcome
  if type(msg.error) == "table" and type(msg.error.code) == "string" then
    outcome = { status = "error", code = msg.error.code }
  elseif type(msg.text) == "string" then
    outcome = { status = "ready", text = msg.text,
      full_tool_output_unavailable = msg.full_tool_output_unavailable == true or nil }
  else
    outcome = { status = "error", code = "invalid_tool_result_reply" }
  end
  return settle(msg, state, outcome)
end

function M.timeout(msg, state)
  return settle(msg, state, { status = "error", code = "lookup_timed_out" })
end

return M
