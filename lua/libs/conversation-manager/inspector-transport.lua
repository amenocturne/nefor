-- Example-agent-only transport. Ordered bus markers never contain request data or
-- an outcome. The authenticated TUI bridge consumes the private reply exactly
-- where its marker would otherwise have appeared in the egress stream.
local protocol = require("nefor.conversation_protocol")
local session = require("nefor.session_protocol")
local replay = require("libs.sessions.replay")
local M = {}

local function text_id(value)
  return type(value) == "string" and #value > 0 and #value <= 512
end

function M.new(opts)
  local opening
  local pending, count, pending_bytes = {}, 0, 0
  local max_pending_bytes = opts.max_pending_bytes or 4 * 1024 * 1024

  local function encode(from, body)
    return opts.encode({ type = "event", from = from, ts = opts.now(), body = body })
  end

  local function clear()
    pending, count, pending_bytes = {}, 0, 0
  end

  local function disconnect()
    opening = nil
    clear()
  end

  local function lifecycle(kind, body)
    if kind == session.session_start.kind then
      opening = { session_id = body.session_id, producer_id = body.producer_id,
        resume_id = body.resume_id, request_id = body.request_id }
      clear()
    elseif (kind == session.session_end.kind and replay.same_session(opening, body))
        or (kind == session.transition_failed.kind and replay.retires_opening(opening, body)) then
      disconnect()
    end
  end

  local function stage(phase, from, marker, value)
    if not opening or count >= 64 then return false end
    local token = opts.mint()
    local wire = encode(from, marker { token = token })
    local bytes = #wire + (type(value) == "string" and #value or #opts.encode(value))
    if pending_bytes + bytes > max_pending_bytes then return false end
    pending[token] = { phase = phase, opening = opening, value = value, marker = wire, bytes = bytes }
    count, pending_bytes = count + 1, pending_bytes + bytes
    if not opts.try_send(wire) then
      pending[token] = nil
      count, pending_bytes = count - 1, pending_bytes - bytes
      return false
    end
    return true
  end

  local function take(phase, token, exact_marker)
    local slot = pending[token]
    if not slot or slot.phase ~= phase or slot.opening ~= opening
        or (exact_marker and slot.marker ~= exact_marker) then return end
    pending[token] = nil
    count, pending_bytes = count - 1, pending_bytes - slot.bytes
    return slot
  end

  local function publish_request(env)
    local body = env.body
    if body.kind ~= protocol.tool_result_request.kind then return false end
    if env.from == "nefor-tui" and text_id(body.request_id) and text_id(body.conversation_id)
        and text_id(body.tool_call_id) then
      stage("request", "nefor-tui", protocol.inspector_request_pending, protocol.tool_result_request {
        request_id = body.request_id, conversation_id = body.conversation_id, tool_call_id = body.tool_call_id,
      })
    end
    -- An invalid, stale or overloaded private lookup uses the existing UI
    -- timeout. Never fall back to publishing the request or text on the bus.
    return true
  end

  local function take_request(entry, env, manager_opening)
    if env.from ~= "nefor-tui" or not replay.original_broadcast_step(entry) then return end
    local slot = take("request", env.body.token, entry.payload)
    if not slot or not replay.same_opening(slot.opening, manager_opening or {}) then return end
    return slot.value, slot.opening
  end

  local function publish_reply(body, request_opening)
    if not opening or request_opening ~= opening then return end
    local wire = encode("conversation-manager", body)
    local admitted = opts.check_frame(wire)
    if not admitted and body.text ~= nil then
      wire = encode("conversation-manager", protocol.tool_result_reply {
        request_id = body.request_id, conversation_id = body.conversation_id, tool_call_id = body.tool_call_id,
        error = { code = "tool_result_reply_too_large" },
      })
      admitted = opts.check_frame(wire)
    end
    if admitted then stage("reply", "conversation-manager", protocol.inspector_reply_pending, wire) end
  end

  local function take_reply(env)
    if env.from ~= "conversation-manager" or env.replay or not env.original_broadcast_step then return end
    local slot = take("reply", env.body.token)
    return slot and slot.value
  end

  return { publish_request = publish_request, take_request = take_request,
    publish_reply = publish_reply, take_reply = take_reply, lifecycle = lifecycle, disconnect = disconnect,
    pending_count = function() return count end }
end

return M
