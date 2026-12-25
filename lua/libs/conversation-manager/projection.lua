-- What the model reads of a conversation.
--
--   the messages on the branch ──> content of each ──> since the last checkpoint
--
-- A provider sends what `context` returns. The results of one answer's tool calls share
-- the room that a request has, so a long one is cut (libs/model-context.lua). The facts
-- keep its two ends and the room it got, which is why the same text comes out in every copy
-- of the conversation. The chat shows it with `result_content` and `tool_result_text`.

local domain = require("libs.conversation-manager.domain")
local model_context = require("libs.model-context")

local M = {}

-- === Results of tools ===

-- What the model reads as the result of a call; nothing while there is none. Without a
-- budget it is all of it: an image, or a short notice in place of a result.
function M.result_content(call)
  local value
  if call.status == "result" then value = call.result
  elseif call.status == "error" then value = "[tool error] " .. call.error
  else return nil end
  if not call.context_budget then return value end
  local entry = { value = value, original_size = call.original_size, output_path = call.output_path }
  return model_context.render_tool_text_at_budget(entry, call.context_budget)
end

-- The text of a result, or nothing and why there is none; and where all of the output
-- is, when this is only a part of it.
function M.tool_result_text(conversation, tool_call_id)
  local call = conversation and conversation.exchange_by_tool_call_id[tool_call_id]
  if not call then return nil, "tool_call_not_found" end
  local content = M.result_content(call)
  if content == nil then return nil, "tool_result_not_settled" end
  if type(content) ~= "string" then return nil, "unsupported_tool_result_text" end
  return content, nil, call.full_tool_output_path
end

-- === Messages ===

-- The text of a message; or its value, if it has one and no text.
local function said(message)
  local text, values = {}, {}
  for _, chunk in ipairs(message.chunks) do
    if chunk.kind == "text" then text[#text + 1] = chunk.data
    elseif chunk.kind == "structured" then values[#values + 1] = chunk.data end
  end
  text = table.concat(text)
  if text == "" and #values == 1 then return values[1] end
  return text
end

local function content_of(conversation, message)
  if message.tool_exchange_id then
    return M.result_content(conversation.exchange_by_id[message.tool_exchange_id])
  end
  local content = message.authored_prompt or said(message)
  -- An answer that was stopped before it said anything. A model needs some text.
  if message.status == "interrupted" and message.role == "assistant" and #message.exchange_ids == 0
      and type(content) == "string" and not content:find("%S") then
    return "[interrupted by user]"
  end
  return content
end

local function message_for_model(conversation, message)
  local calls = {}
  for i, id in ipairs(message.exchange_ids) do
    local call = conversation.exchange_by_id[id]
    calls[i] = { id = call.tool_call_id, name = call.tool_name, arguments = call.arguments }
  end
  return {
    id = message.id, role = message.role, content = content_of(conversation, message),
    tool_calls = calls, tool_call_id = message.tool_call_id, tool_name = message.tool_name,
    provider_context = message.provider_context,
  }
end

-- === The context ===

-- How full the context was with the model's last answer: { provider, model,
-- latest_response_usage }. Nothing right after a compaction, until the model answers.
local function last_usage(conversation, provider, model)
  for i = #conversation.usages, 1, -1 do
    local usage = conversation.usages[i]
    if conversation.branch[usage.history_id] then
      if usage.compacted then return end
      if usage.provider == provider and usage.model == model then return usage end
    end
  end
end

-- The same for the model that the conversation is with.
function M.response_usage(conversation)
  return last_usage(conversation, conversation.provenance.provider, conversation.provenance.model)
end

-- The last compaction that this model can use for the first `length` messages.
local function last_compaction(conversation, provider, model, length)
  for i = #conversation.compactions, 1, -1 do
    local op = conversation.compactions[i]
    if op.status == "completed" and conversation.branch[op.history_id] and op.history_cutoff <= length
        and op.provider == provider and op.model == model then return op end
  end
end

-- Where the conversation is, and how much of its context the model has used. `options`
-- can name another `provider` and `model` than the conversation's own, and a
-- `history_cutoff`: then only that many messages count.
--
--   watermark, history_id   the number of the last fact, and the last message
--   history_length          how many messages the model reads
--   safe_history_cutoff     how many of them a compaction can replace
--   policy_state            what the model was told of its context (domain.lua)
--   latest_response_usage   how full it was with the last answer
--   pending_compaction      a compaction that hasn't ended: { request_id }
--   compaction              the last one that did: { request_id, history_cutoff }
function M.summary(conversation, options)
  options = options or {}
  local provider, model = options.provider, options.model
  if not provider then provider, model = conversation.provenance.provider, conversation.provenance.model end
  local messages = domain.context_messages(conversation)
  local length = math.min(options.history_cutoff or #messages, #messages)
  local usage, pending = last_usage(conversation, provider, model), domain.pending_compaction(conversation)
  local done = last_compaction(conversation, provider, model, length)
  return {
    watermark = conversation.last_sequence, history_id = conversation.head, history_length = length,
    safe_history_cutoff = domain.safe_history_cutoff(messages, length),
    policy_state = domain.policy_state(conversation, provider, model),
    latest_response_usage = usage and usage.latest_response_usage,
    pending_compaction = pending and { request_id = pending.request_id },
    compaction = done and { request_id = done.request_id, history_cutoff = done.history_cutoff },
  }
end

-- A checkpoint stands for what was said, not for what the model has to know all along: its
-- system prompt, and the skills of the projects it works in, of which it is told once. What it
-- is told in a turn, such as how full its context is, is about that moment.
local function is_for_the_whole_conversation(message)
  return message.role == "system" and not message.turn_id
end

-- What a provider needs to ask the model: the summary, and
--
--   messages                every message that the model reads
--   compaction.checkpoint   what stands for the first of them, if the model can read it
--   short_messages          and then what the model reads with it: what it was told for the
--                           whole conversation, and the messages after the checkpoint
--
-- Every provider makes this from its own copy of the conversation. It is never sent over
-- the bus.
function M.context(conversation, options)
  local context, messages, short_messages = M.summary(conversation, options), {}, {}
  local done = context.compaction
  local replaced = done and done.history_cutoff or 0
  for i, message in ipairs(domain.context_messages(conversation)) do
    if i > context.history_length then break end
    messages[i] = message_for_model(conversation, message)
    if i > replaced or is_for_the_whole_conversation(message) then
      short_messages[#short_messages + 1] = messages[i]
    end
  end
  context.messages = messages
  if done then
    done.checkpoint = conversation.compaction_by_id[done.request_id].checkpoint
    context.short_messages = short_messages
  end
  return context
end

return M
