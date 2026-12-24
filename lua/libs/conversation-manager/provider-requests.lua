-- Requests to the model, on their way between a node and a provider.
--
--   node ──conversation.provider.invoke.request──> here ──.invoke──> provider
--   node <──conversation.provider.event── here <──.event.reported── provider
--
-- A request names a conversation and has nothing of what is in it. Passing here, it comes
-- to the provider behind the facts it is about. What the provider counted of the context
-- becomes a fact on the way back.

local protocol = require("nefor.provider_protocol")
local context_usage = require("nefor.context_usage")
local domain = require("libs.conversation-manager.domain")

local M = {}

local LAST = { completed = true, result = true, failed = true, error = true, interrupted = true }

local function why_not(conversation, body)
  if not conversation then return "conversation_not_found" end
  -- The sender knows of a fact that isn't here.
  if body.context_watermark and conversation.last_sequence < body.context_watermark then
    return "conversation_watermark_stale"
  end
  if domain.pending_compaction(conversation) then return "compaction_pending" end
end

-- `record` and `send` are the manager's (runtime.lua). Returns the handlers, by the kind of
-- their message.
function M.handlers(store, record, send)
  local on = {}
  local open = {} -- by request id: conversation_id, model, and how often the provider has counted

  on[protocol.invoke_requested.kind] = function(body)
    local conversation = store:peek(body.conversation_id)
    local code = why_not(conversation, body)
    if code then
      return send(protocol.invoke_rejected { request_id = body.request_id, conversation_id = body.conversation_id,
        provider = body.provider, code = code })
    end
    open[body.request_id] = { conversation_id = body.conversation_id, model = body.model, counted = 0 }
    body.watermark, body.context_watermark = conversation.last_sequence, nil
    send(protocol.generate(body))
  end

  on[protocol.cancel_requested.kind] = function(body)
    local request = open[body.request_id]
    if not request then return end
    open[body.request_id] = nil
    send(protocol.cancel { request_id = body.request_id, conversation_id = request.conversation_id, provider = body.provider })
  end

  -- What still comes after the end of a request, or after it was cancelled, is for nobody.
  on[protocol.event_reported.kind] = function(body)
    local request = open[body.request_id]
    if not request then return end
    local measured = context_usage.measurement(body.latest_response_usage)
    if measured and (body.model == nil or request.model == nil or body.model == request.model) then
      request.counted = request.counted + 1
      record { kind = "response_usage_recorded", conversation_id = request.conversation_id, request_id = body.request_id,
        event_id = ("response-usage:%s:%d"):format(body.request_id, request.counted),
        provider = body.provider, model = body.model or request.model, latest_response_usage = measured }
    end
    body.conversation_id = request.conversation_id
    send(protocol.event(body))
    if LAST[body.event] then open[body.request_id] = nil end
  end

  return on
end

return M
