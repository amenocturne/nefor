-- Notices and compactions: what keeps a conversation within its model's context.
-- domain.lua says what they are. The nodes decide when, the provider makes the
-- checkpoint, and here both are written down.
--
--   conversation.context.notice.append        tell the model how full its context is
--   conversation.context.notice.bind          a request had the notice in its context
--   conversation.context.notice.acknowledge   and it got an answer
--   conversation.context.compact.request      the provider hears the fact and begins
--   conversation.context.compact.cancel       from whoever asked for it
--   conversation.context.compact.complete     from the provider, with the checkpoint
--   conversation.context.compact.failed       from the provider
--
-- Every command names the conversation, the model, and where the sender thinks the
-- conversation is: `epoch_id`, `history_id` and a watermark. When the conversation has
-- gone on since, the command is refused.

local protocol = require("nefor.conversation_protocol")

local M = {}

local function pick(from, fields)
  local out = {}
  for _, field in ipairs(fields) do out[field] = from[field] end
  return out
end

local binding = { "conversation_id", "provider", "model", "epoch_id", "history_id" }

-- `record` and `send` are the manager's (runtime.lua). Returns the handlers, by the kind of
-- their message, and `give_up(op, why)` for a compaction that nobody will finish.
function M.handlers(store, record, send)
  local on = {}

  local function notice(kind)
    return function(body)
      local fact = pick(body, binding)
      fact.kind, fact.turn_id, fact.request_id = kind, body.turn_id, body.request_id
      if kind == "context_notice_appended" then
        for field, value in pairs(body.notice_data) do fact[field] = value end
        fact.text, fact.expected_watermark = body.text, body.expected_watermark
        fact.notice_id = ("notice:%s:%d"):format(body.conversation_id, body.expected_watermark)
        fact.message_id = fact.notice_id .. ":message"
      else
        fact.notice_id, fact.context_watermark = body.notice_id, body.context_watermark
      end
      fact.event_id = ("%s:%s:%s"):format(fact.notice_id, kind, body.request_id or body.expected_watermark)
      local event, refused = record(fact)
      local reply = { command_id = body.command_id, request_id = body.request_id, conversation_id = body.conversation_id }
      if not event then
        reply.code = refused.code
        return send(protocol.context_notice_rejected(reply))
      end
      reply.operation = kind
      reply.receipt = { notice_id = fact.notice_id, epoch_id = fact.epoch_id, watermark = event.sequence }
      send(protocol.context_notice_accepted(reply))
    end
  end
  on[protocol.context_notice_append.kind] = notice("context_notice_appended")
  on[protocol.context_notice_bind.kind] = notice("context_notice_included")
  on[protocol.context_notice_acknowledge.kind] = notice("context_notice_delivered")

  -- A fact about the compaction `op`: `step` is requested, completed or failed.
  local function compaction(op, step, fields)
    fields.kind, fields.event_id = "context_compaction_" .. step, ("compaction:%s:%s"):format(op.request_id, step)
    fields.request_id = op.request_id
    for field, value in pairs(pick(op, binding)) do fields[field] = value end
    return record(fields)
  end

  local function give_up(op, message)
    compaction(op, "failed", { error = { code = "compaction_interrupted", message = message } })
  end

  local function reply(message, body, fields)
    fields.request_id, fields.conversation_id = body.request_id, body.conversation_id
    send(message(fields))
  end

  on[protocol.context_compact_request.kind] = function(body)
    local event, refused = compaction(body, "requested",
      pick(body, { "turn_id", "history_cutoff", "context_watermark", "trigger", "tool_call_id", "provider_options" }))
    if event then return reply(protocol.context_compact_accepted, body, { sequence = event.sequence }) end
    reply(protocol.context_compact_rejected, body, { code = refused.code, context = refused.context })
  end

  -- What the provider says about a compaction that was given up comes too late, and
  -- changes nothing.
  on[protocol.context_compact_complete.kind] = function(body)
    compaction(body, "completed", { checkpoint = body.checkpoint })
  end
  on[protocol.context_compact_failed.kind] = function(body)
    compaction(body, "failed", { error = body.error })
  end

  on[protocol.context_compact_cancel.kind] = function(body)
    local conversation = store:peek(body.conversation_id)
    local op = conversation and conversation.compaction_by_id[body.request_id]
    if not op or op.status ~= "pending" then
      return reply(protocol.context_compact_rejected, body, { code = "compaction_request_not_pending" })
    end
    give_up(op, body.reason or "Compaction interrupted")
    reply(protocol.context_compact_cancelled, body, {})
  end

  return on, give_up
end

return M
