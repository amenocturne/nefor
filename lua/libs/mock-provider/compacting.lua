-- The translator for a mock that plays a provider which can shorten a conversation.
-- TODO: delete it with `translated-provider`.

local oa = require("libs.compositors.openai-translator")
local message_type = require("nefor.message_type").new

local FORMAT = "chatgpt.responses.compaction.v1"

local function translator(name)
  local t = oa.translator(name)
  local kinds, prefix = t.kinds, name .. "."
  kinds.compaction_request = prefix .. "compaction.request"
  kinds.compaction_cancel = prefix .. "compaction.cancel"
  kinds.compaction_result = prefix .. "compaction.result"
  kinds.compaction_retry = prefix .. "compaction.retry"

  -- Only the model that made a checkpoint can read it.
  local function usable(checkpoint, model)
    return checkpoint.provider == name and checkpoint.model == model
      and checkpoint.format == FORMAT and #(checkpoint.artifact.items or {}) > 0
  end

  local function model_input(context, model)
    local checkpoint = context.compaction and context.compaction.checkpoint
    if checkpoint and usable(checkpoint, model) then return context.tail_messages, checkpoint end
    return context.messages
  end

  function t.complete(request, context)
    local source, checkpoint = model_input(context, request.model)
    local messages, err = oa.context_messages(source)
    if not messages then return nil, err end
    local body = message_type(kinds.completion_request)(request)
    if checkpoint then
      body.conversation_context = { compaction = { checkpoint = checkpoint }, tail_messages = messages }
    else
      body.messages = messages
    end
    return body
  end

  t.compaction_capability = function() return { kind = "supported" } end

  function t.compact_context(input)
    local request = input.request
    local source, checkpoint = model_input(input.context, request.model)
    local messages, err = oa.context_messages(source)
    if not messages then return nil, err end
    return {
      kind = kinds.compaction_request, request_id = request.request_id,
      conversation_id = request.conversation_id, model = request.model, trigger = request.trigger,
      provider_options = request.provider_options,
      model_context_artifact = checkpoint and checkpoint.artifact, messages = messages,
    }
  end

  -- The checkpoint a compaction ended with, or `nil, err`.
  function t.compaction_checkpoint(body, request)
    if body.error then return nil, body.error end
    local checkpoint = { provider = name, model = body.model, format = FORMAT,
      artifact = body.model_context_artifact or {} }
    if usable(checkpoint, request.model) then return checkpoint end
    return nil, { code = "compaction_checkpoint_invalid", message = "Native checkpoint is incompatible or empty" }
  end

  function t.cancel_compaction(request_id)
    return { kind = kinds.compaction_cancel, request_id = request_id }
  end

  return t
end

return { translator = translator }
