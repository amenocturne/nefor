-- What the model reads of a conversation.
--
--   the messages on the branch ──> content of each ──> since the last checkpoint
--
-- A provider sends what `context` returns. The results of one answer's tool calls share
-- the room that a request has, so a long one is cut (libs/model-context.lua); the facts
-- keep its two ends, which is why the same text comes out in every copy of the
-- conversation. The chat shows it with `result_content` and `tool_result_text`.

local domain = require("libs.conversation-manager.domain")
local model_context = require("libs.model-context")

local M = {}

-- === Results of tools ===

local function settled(call)
  return call.status == "result" or call.status == "error"
end

local function result_of(call)
  if call.status == "result" then return call.result end
  if call.error_format == "prefixed" then return "[tool error] " .. call.error end
  if call.error_format == "verbatim" then return call.error end
  return call.error_content
end

-- What the model reads of the results that share the room, by the id of the call. How
-- much each gets is known when all results of the answer are in; nothing until then.
local function shared_results(conversation, answer)
  local contents, entries, ids = {}, {}, {}
  for _, id in ipairs(answer.exchange_ids) do
    local call = conversation.exchange_by_id[id]
    if not settled(call) then return {} end
    if call.allocation == "continuation" then
      local entry = { value = result_of(call), original_size = call.original_size, output_path = call.output_path }
      if call.context_budget then
        contents[id] = model_context.render_tool_text_at_budget(entry, call.context_budget)
      else
        entries[#entries + 1], ids[#ids + 1] = entry, id
      end
    end
  end
  for i, content in ipairs(model_context.project_tool_contents(entries)) do contents[ids[i]] = content end
  return contents
end

-- What the model reads as the result of a finished call; nothing while that isn't known.
function M.result_content(conversation, call)
  if call.allocation ~= "continuation" then return result_of(call) end
  return shared_results(conversation, conversation.message_by_id[call.message_id])[call.id]
end

-- The text of a result, or nothing and why there is none; and where all of the output
-- is, when this is only a part of it.
function M.tool_result_text(conversation, tool_call_id)
  local call = conversation and conversation.exchange_by_tool_call_id[tool_call_id]
  if not call then return nil, "tool_call_not_found" end
  local content = M.result_content(conversation, call)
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

local function content_of(conversation, message, shared)
  if message.tool_exchange_id then
    local call = conversation.exchange_by_id[message.tool_exchange_id]
    if call.allocation ~= "continuation" then return result_of(call) end
    local answer = conversation.message_by_id[call.message_id]
    shared[answer] = shared[answer] or shared_results(conversation, answer)
    return shared[answer][call.id]
  end
  local content = message.authored_prompt or said(message)
  -- An answer that was stopped before it said anything. A model needs some text.
  if message.status == "interrupted" and message.role == "assistant" and #message.exchange_ids == 0
      and type(content) == "string" and not content:find("%S") then
    return "[interrupted by user]"
  end
  return content
end

local function message_for_model(conversation, message, shared)
  local calls = {}
  for i, id in ipairs(message.exchange_ids) do
    local call = conversation.exchange_by_id[id]
    calls[i] = { id = call.tool_call_id, name = call.tool_name, arguments = call.arguments }
  end
  return {
    id = message.id, role = message.role, content = content_of(conversation, message, shared),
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

-- What a provider needs to ask the model: the summary, and
--
--   messages                every message that the model reads
--   compaction.checkpoint   what stands for the first of them, if the model can read it
--   tail_messages           and then the ones after that
--
-- Every provider makes this from its own copy of the conversation. It is never sent over
-- the bus.
function M.context(conversation, options)
  local context, messages, shared = M.summary(conversation, options), {}, {}
  for i, message in ipairs(domain.context_messages(conversation)) do
    if i > context.history_length then break end
    messages[i] = message_for_model(conversation, message, shared)
  end
  context.messages = messages
  local done = context.compaction
  if done then
    done.checkpoint = conversation.compaction_by_id[done.request_id].checkpoint
    context.tail_messages = table.move(messages, done.history_cutoff + 1, #messages, 1, {})
  end
  return context
end

return M
