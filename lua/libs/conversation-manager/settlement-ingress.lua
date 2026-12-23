-- Example-agent-owned handoff between authenticated MAG ingress and the manager's
-- ordered live fold. Only the small marker is published to the bus.
local protocol = require("nefor.conversation_protocol")
local context = require("libs.model-context-policy")
local replay = require("libs.sessions.replay")
local M = {}

local function text_id(value)
  return type(value) == "string" and value ~= ""
end

local function eligible(fact)
  if type(fact) ~= "table" or fact.allocation ~= "continuation"
      or not text_id(fact.event_id) or not text_id(fact.conversation_id)
      or not text_id(fact.exchange_id) then return false end
  if fact.kind == "tool_result_recorded" then
    return type(fact.result) == "string" and fact.error == nil
  end
  return fact.kind == "tool_error_recorded" and fact.error_format == "prefixed"
    and type(fact.error) == "string"
    and fact.result == nil and fact.error_content == nil
end

-- opts.item_limit: the largest tool result admitted; defaults to the context
-- policy's.
function M.new(opts)
  opts = opts or {}
  local to_json, now = opts.encode or nefor.json.encode, opts.now or nefor.engine.now
  local try_send, mint = opts.try_send or nefor.engine.try_send, opts.mint or require("core.envelope").uuid_lite
  local item_limit = opts.item_limit or context.item_limit
  local pending, count, pending_bytes = {}, 0, 0
  local max_pending_bytes = opts.max_pending_bytes or 16 * 1024 * 1024

  local function encode(from, body)
    return to_json({ type = "event", from = from, ts = now(), body = body })
  end

  local function reject(fact, code)
    local sent, err = try_send(encode("conversation-manager", protocol.fact_rejected {
      event_id = fact.event_id, conversation_id = fact.conversation_id, code = code,
    }))
    if not sent then error(err and err.message or "could not report settlement admission failure", 0) end
  end

  -- This is called only by the MAG transport actor.
  local function publish(env)
    local body = env.body
    if env.from ~= "mag" or body.kind ~= protocol.fact_append.kind
        or body.image_append_id ~= nil or not eligible(body.fact) then return false end
    local fact = body.fact
    if #(fact.result or fact.error) > item_limit then
      reject(fact, "tool_settlement_body_too_large"); return true
    end
    if count >= 256 then reject(fact, "tool_settlement_ingress_full"); return true end
    -- Bound retained metadata as well as result text. This encoding stays
    -- private, is not staged, and includes the actual escaped byte size.
    local encoded = to_json(fact)
    if not encoded then reject(fact, "tool_settlement_preparation_failed"); return true end
    local bytes = #encoded
    if pending_bytes + bytes > max_pending_bytes then
      reject(fact, "tool_settlement_ingress_full"); return true
    end
    local token = mint()
    local payload = encode("mag", protocol.tool_settlement_pending {
      token = token, event_id = fact.event_id, conversation_id = fact.conversation_id,
    })
    bytes = bytes + #payload
    if pending_bytes + bytes > max_pending_bytes then
      reject(fact, "tool_settlement_ingress_full"); return true
    end
    pending[token] = { payload = payload, fact = fact, bytes = bytes }
    count, pending_bytes = count + 1, pending_bytes + bytes
    local sent = try_send(payload)
    if not sent then
      pending[token] = nil
      count, pending_bytes = count - 1, pending_bytes - bytes
      reject(fact, "tool_settlement_marker_rejected")
    end
    return true
  end

  local function take(entry, from, body)
    if from ~= "mag" or not replay.original_broadcast_step(entry) then return end
    local slot = pending[body.token]
    if not slot or slot.payload ~= entry.payload then return end
    pending[body.token] = nil
    count, pending_bytes = count - 1, pending_bytes - slot.bytes
    return slot.fact
  end

  return { publish = publish, take = take, pending_count = function() return count end }
end

return M
