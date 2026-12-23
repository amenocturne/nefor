-- Example-agent-only transport. Ordered bus markers never contain request data or
-- an outcome. The authenticated TUI bridge consumes the private reply exactly
-- where its marker would otherwise have appeared in the egress stream.
local protocol = require("nefor.conversation_protocol")
local replay = require("libs.sessions.replay")
local M = {}

local function text_id(value)
  return type(value) == "string" and #value > 0 and #value <= 512
end

function M.new(opts)
  opts = opts or {}
  local to_json, now = opts.encode or nefor.json.encode, opts.now or nefor.engine.now
  local try_send, mint = opts.try_send or nefor.engine.try_send, opts.mint or require("core.envelope").uuid_lite
  local opened = false
  local pending, count, pending_bytes = {}, 0, 0
  local max_pending_bytes = opts.max_pending_bytes or 4 * 1024 * 1024

  local function encode(from, body)
    return to_json({ type = "event", from = from, ts = now(), body = body })
  end

  local function disconnect()
    opened = false
    pending, count, pending_bytes = {}, 0, 0
  end

  local function open() opened = true end

  local function stage(phase, from, marker, value)
    if not opened or count >= 64 then return false end
    local token = mint()
    local wire = encode(from, marker { token = token })
    local bytes = #wire + (type(value) == "string" and #value or #to_json(value))
    if pending_bytes + bytes > max_pending_bytes then return false end
    pending[token] = { phase = phase, value = value, marker = wire, bytes = bytes }
    count, pending_bytes = count + 1, pending_bytes + bytes
    if not try_send(wire) then
      pending[token] = nil
      count, pending_bytes = count - 1, pending_bytes - bytes
      return false
    end
    return true
  end

  local function take(phase, token, exact_marker)
    local slot = pending[token]
    if not slot or slot.phase ~= phase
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

  local function take_request(entry, env)
    if env.from ~= "nefor-tui" or not replay.original_broadcast_step(entry) then return end
    local slot = take("request", env.body.token, entry.payload)
    return slot and slot.value
  end

  local function publish_reply(body)
    local wire = encode("conversation-manager", body)
    stage("reply", "conversation-manager", protocol.inspector_reply_pending, wire)
  end

  local function take_reply(env)
    if env.from ~= "conversation-manager" or not env.original_broadcast_step then return end
    local slot = take("reply", env.body.token)
    return slot and slot.value
  end

  return { publish_request = publish_request, take_request = take_request,
    publish_reply = publish_reply, take_reply = take_reply, open = open, disconnect = disconnect,
    pending_count = function() return count end }
end

return M
