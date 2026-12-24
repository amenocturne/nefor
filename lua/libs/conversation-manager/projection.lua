local domain = require("libs.conversation-manager.domain")
local chat_text = require("nefor.chat_text")
local model_context = require("libs.model-context")
local images = require("libs.conversation-manager.image-occurrences")

local M = {}

local function projected_exchange(exchange)
  return {
    id = exchange.id,
    tool_call_id = exchange.tool_call_id,
    message_id = exchange.message_id,
    name = exchange.tool_name,
    status = exchange.status,
    arguments = domain.copy(exchange.arguments),
    completion_delivery = exchange.completion_delivery,
    allocation = exchange.allocation,
    result = domain.copy(exchange.result),
    error = domain.copy(exchange.error),
  }
end

local function settlement_content(exchange)
  if exchange.status == "result" then return exchange.result end
  if exchange.error_format == "prefixed" then return "[tool error] " .. exchange.error end
  if exchange.error_format == "verbatim" then return exchange.error end
  return exchange.error_content
end

local function settled(exchange)
  return exchange.status == "result" or exchange.status == "error"
end

local function batch_settled(conversation, assistant)
  if assistant.status == "open" then return false end
  for _, id in ipairs(assistant.exchange_ids) do
    if not settled(conversation.exchange_by_id[id]) then return false end
  end
  return true
end

local function continuation_contents(conversation, assistant_id)
  -- Membership and remainder order come from the assistant's original calls.
  -- Until the batch settles, a later sibling can still change every share.
  local ids, entries, by_exchange = {}, {}, {}
  local assistant = conversation.message_by_id[assistant_id]
  if not batch_settled(conversation, assistant) then return by_exchange end
  for _, id in ipairs(assistant.exchange_ids) do
    local exchange = conversation.exchange_by_id[id]
    if exchange.allocation == "continuation" then
      local value = settlement_content(exchange)
      -- The worker can allocate against workflow results in the same round.
      -- Replay must use that text rather than expand it with a tool-only budget.
      if exchange.context_budget ~= nil then
        by_exchange[id] = model_context.render_tool_text_at_budget({ value = value,
          original_size = exchange.original_size, output_path = exchange.output_path }, exchange.context_budget)
      elseif exchange.status == "result" and images.is_image_metadata(value) then
        -- Chat folds metadata from recorded inline-image facts. Preserve the
        -- image's exemption without resolving or copying its unavailable bytes.
        by_exchange[id] = value
      elseif value ~= nil then
        ids[#ids + 1] = id
        entries[#entries + 1] = { value = value,
          original_size = exchange.original_size, output_path = exchange.output_path }
      end
    end
  end
  for i, content in ipairs(model_context.project_tool_contents(entries)) do
    by_exchange[ids[i]] = content
  end
  return by_exchange
end

local function projected_message(conversation, message, include_provider_context, tool_batches)
  local chunks = domain.copy(message.chunks)
  local text = {}
  local reasoning = {}
  local structured = {}
  local tool_calls = {}
  for _, chunk in ipairs(chunks) do
    if chunk.kind == "text" and type(chunk.data) == "string" then text[#text + 1] = chunk.data end
    if chunk.kind == "reasoning" and type(chunk.data) == "string" then reasoning[#reasoning + 1] = chunk.data end
    if chunk.kind == "structured" then
      structured[#structured + 1] = domain.copy(chunk.data)
    end
  end
  for _, exchange_id in ipairs(message.exchange_ids) do
    local exchange = conversation.exchange_by_id[exchange_id]
    if exchange then
      tool_calls[#tool_calls + 1] = {
        id = exchange.tool_call_id,
        name = exchange.tool_name,
        arguments = domain.copy(exchange.arguments),
        status = exchange.status,
      }
    end
  end
  local content = table.concat(text)
  if content == "" and #structured == 1 then content = domain.copy(structured[1]) end
  local settlement = message.tool_exchange_id and conversation.exchange_by_id[message.tool_exchange_id]
  if settlement then
    content = nil
    if message.status ~= "open" and settled(settlement) then
      if settlement.allocation == "continuation" then
        local assistant_id = settlement.message_id
        if not tool_batches[assistant_id] then
          tool_batches[assistant_id] = continuation_contents(conversation, assistant_id)
        end
        content = tool_batches[assistant_id][settlement.id]
      else
        content = settlement_content(settlement)
      end
      content = domain.copy(content)
      if type(content) == "string" then text[1] = content
      elseif content ~= nil then structured[1] = content end
    end
  end
  local presentation = {
    role = message.role,
    authored_prompt = message.authored_prompt,
    text = table.concat(text),
    structured = structured,
  }
  local display_text = chat_text.display_text(presentation, type(nefor) == "table" and nefor.json or nil)
  local projected = {
    id = message.id,
    turn_id = message.turn_id,
    submission_ids = domain.copy(message.submission_ids or {}),
    input_cause = message.input_cause,
    delivery_id = message.delivery_id,
    role = message.role,
    status = message.status,
    visibility = message.visibility or "transcript",
    tool_call_id = message.tool_call_id,
    tool_name = message.tool_name,
    tool_exchange_id = message.tool_exchange_id,
    tool_allocation = settlement and settlement.allocation,
    tool_error = settlement and settlement.status == "error",
    completion_delivery = settlement and settlement.completion_delivery,
    chunks = chunks,
    content = content,
    text = table.concat(text),
    display_text = display_text,
    authored_prompt = message.authored_prompt,
    reasoning = table.concat(reasoning),
    structured = structured,
    tool_calls = tool_calls,
    terminal = domain.copy(message.terminal),
  }
  if include_provider_context then
    projected.provider_context = domain.copy(message.provider_context)
  end
  return projected
end

local function provider_message(projected)
  projected.content = chat_text.provider_content(projected, projected.content)
  local empty_text = projected.content == nil
    or (type(projected.content) == "string" and projected.content:match("^%s*$") ~= nil)
  if projected.role == "assistant" and projected.status == "interrupted" and empty_text
      and #projected.tool_calls == 0 then
    projected.content = "[interrupted by user]"
  end
  return projected
end

local function active_message(conversation, message)
  return conversation.branch[message.id]
end

local function in_model_history(conversation, message)
  return active_message(conversation, message) and message.visibility ~= "discarded"
end

local function tool_result_ready(conversation, exchange, message)
  local assistant = conversation.message_by_id[exchange.message_id]
  if not settled(exchange) or not message or message.status == "open" or assistant.status == "open" then
    return false
  end
  return exchange.allocation ~= "continuation" or batch_settled(conversation, assistant)
end

-- What the model reads as the result of a finished call. Nothing while that isn't
-- known: the results of one answer share the room there is, so none is before all are in.
function M.result_content(conversation, exchange)
  if exchange.allocation ~= "continuation" then return settlement_content(exchange) end
  return continuation_contents(conversation, exchange.message_id)[exchange.id]
end

function M.tool_result_text(conversation, tool_call_id)
  if not conversation then return nil, "conversation_not_found" end
  local exchange
  for _, candidate in ipairs(conversation.exchanges) do
    if candidate.tool_call_id == tool_call_id
        and in_model_history(conversation, conversation.message_by_id[candidate.message_id]) then
      if exchange then return nil, "tool_result_ambiguous" end
      exchange = candidate
    end
  end
  if not exchange then return nil, "tool_call_not_found" end

  local message
  for _, candidate in ipairs(conversation.messages) do
    if candidate.tool_exchange_id == exchange.id and in_model_history(conversation, candidate) then
      if message then return nil, "tool_result_ambiguous" end
      message = candidate
    end
  end
  if not tool_result_ready(conversation, exchange, message) then return nil, "tool_result_not_settled" end

  local content = M.result_content(conversation, exchange)
  if type(content) ~= "string" then return nil, "unsupported_tool_result_text" end
  return content, nil, exchange.full_tool_output_path
end

local function compaction_request(compaction)
  return {
    request_id = compaction.request_id,
    history_cutoff = compaction.history_cutoff,
    history_id = compaction.history_id,
    provider = compaction.provider,
    model = compaction.model,
    provider_options = domain.copy(compaction.provider_options),
    epoch_id = compaction.epoch_id, context_watermark = compaction.context_watermark,
    trigger = compaction.trigger, tool_call_id = compaction.tool_call_id,
    conversation_id = compaction.conversation_id,
  }
end

local function public_compaction(compaction, include_checkpoint)
  if not compaction then return nil end
  local out = compaction_request(compaction)
  out.status = compaction.status
  out.error = domain.copy(compaction.error)
  if include_checkpoint then out.checkpoint = domain.copy(compaction.checkpoint) end
  return out
end

local function latest_response(conversation, provider, model)
  local cutoff = 0
  local latest
  for _, compaction in ipairs(conversation.compactions) do
    if compaction.status == "completed" and conversation.branch[compaction.history_id] then
      if (compaction.terminal_sequence or 0) > cutoff then
        cutoff = compaction.terminal_sequence or 0
        latest = compaction.optional_usage and { sequence = cutoff, history_id = compaction.history_id,
          provider = compaction.provider, model = compaction.model, latest_response_usage = compaction.optional_usage } or nil
      end
    end
  end
  local function consider(usage)
    if (provider == nil or (usage.provider == provider and usage.model == model))
        and usage.sequence > cutoff and conversation.branch[usage.history_id]
        and (not latest or usage.sequence > latest.sequence) then latest = usage end
  end
  for _, usage in ipairs(conversation.response_usages or {}) do consider(usage) end
  for _, message in ipairs(conversation.messages) do
    local terminal = message.terminal or {}
    local measured = require("nefor.context_usage").measurement(terminal.latest_response_usage)
    if message.status == "completed" and message.visibility ~= "discarded" and measured then
      local turn = message.turn_id and conversation.turn_by_id[message.turn_id]
      consider({ history_id = message.id, sequence = message.completed_sequence,
        provider = terminal.provider or (turn and turn.provenance.provider) or conversation.provenance.provider,
        model = terminal.model, latest_response_usage = measured })
    end
  end
  if latest and provider and (latest.provider ~= provider or latest.model ~= model) then return nil end
  return domain.copy(latest)
end

-- How much of its context the conversation's own model used last.
function M.response_usage(conversation)
  return latest_response(conversation, conversation.provenance.provider, conversation.provenance.model)
end

function M.conversation(conversation, include_provider_context)
  if not conversation then return nil end
  local messages, active_message_ids, active_turn_ids, tool_batches = {}, {}, {}, {}
  for _, message in ipairs(conversation.messages) do
    if active_message(conversation, message) then
      messages[#messages + 1] = projected_message(conversation, message, include_provider_context, tool_batches)
      active_message_ids[message.id] = true
      if message.turn_id then active_turn_ids[message.turn_id] = true end
    end
  end
  local exchanges = {}
  for _, exchange in ipairs(conversation.exchanges) do
    if active_message_ids[exchange.message_id] then
      exchanges[#exchanges + 1] = projected_exchange(exchange)
    end
  end
  local turns = {}
  for _, turn in ipairs(conversation.turns) do
    if active_turn_ids[turn.id] then turns[#turns + 1] = domain.copy(turn) end
  end
  local compactions = {}
  for _, compaction in ipairs(conversation.compactions) do
    if conversation.branch[compaction.history_id] then
      compactions[#compactions + 1] = public_compaction(compaction, false)
    end
  end
  return {
    id = conversation.id,
    status = conversation.status,
    provenance = domain.copy(conversation.provenance),
    messages = messages,
    exchanges = exchanges,
    retries = domain.copy(conversation.retries),
    turns = turns,
    compactions = compactions,
    response_usage = M.response_usage(conversation),
    policy_state = domain.policy_state(conversation, conversation.provenance.provider, conversation.provenance.model),
    pending_edit = domain.copy(conversation.pending_edit),
    history_head = conversation.head,
    terminal = domain.copy(conversation.terminal),
    last_sequence = conversation.last_sequence,
    watermark = conversation.last_sequence,
  }
end

function M.context(conversation, options)
  if not conversation then return nil end
  options = domain.copy(options or {})
  if options.provider == nil then
    options.provider, options.model = conversation.provenance.provider, conversation.provenance.model
  end
  local source = domain.context_messages(conversation)
  if options.view == "deliveries" then
    local deliveries = {}
    for _, message in ipairs(source) do
      if message.turn_id == options.turn_id and message.status == "completed" and message.delivery_id then
        deliveries[#deliveries + 1] = { turn_id = message.turn_id, status = message.status, delivery_id = message.delivery_id }
      end
    end
    return { watermark = conversation.last_sequence, messages = deliveries }
  end
  local length = math.min(options.history_cutoff or #source, #source)
  local selected = nil
  for index = #conversation.compactions, 1, -1 do
    local candidate = conversation.compactions[index]
    if candidate.status == "completed"
        and conversation.branch[candidate.history_id]
        and candidate.history_cutoff <= length
        and (options.provider == nil or (candidate.provider == options.provider and candidate.model == options.model)) then
      selected = candidate
      break
    end
  end
  local cutoff = selected and selected.history_cutoff or 0
  local messages, tail
  if options.view ~= "model" then
    messages = {}
    if options.view ~= "history" then tail = {} end
    local tool_batches = {}
    for index = 1, length do
      local message = provider_message(projected_message(conversation, source[index], true, tool_batches))
      messages[index] = message
      if tail and index > cutoff then tail[#tail + 1] = domain.copy(message) end
    end
  end
  return {
    messages = messages,
    tail_messages = tail,
    history_length = length,
    safe_history_cutoff = options.view == "model" and domain.safe_history_cutoff(conversation, source, length) or nil,
    compaction = public_compaction(selected, options.view ~= "model"),
    watermark = conversation.last_sequence,
    history_id = conversation.head,
    policy_state = domain.policy_state(conversation, options.provider, options.model),
    latest_response_usage = (function()
      local usage = latest_response(conversation, options.provider, options.model)
      return usage and usage.latest_response_usage or nil
    end)(),
    pending_compaction = public_compaction(domain.pending_compaction(conversation), false),
  }
end

local function through(records, field, sequence)
  local out = {}
  for _, record in ipairs(records) do
    if record[field] and record[field] <= sequence then out[#out + 1] = record end
  end
  return out
end

-- Terminal messages (including interrupted ones) cannot acquire more chunks or
-- calls. Their exchanges can still settle, so project the call status as of
-- acceptance rather than exposing the eventual result/error. All bodies remain
-- in the canonical fold; these lists of references live only for this read.
function M.accepted_compaction(conversation, request_id, sequence)
  local op = conversation and conversation.compaction_by_id[request_id]
  -- No match is not a reconstruction failure for the recorded request.
  if not op or sequence ~= op.requested_sequence then return nil end
  local watermark = op.context_watermark
  local messages = through(conversation.messages, "completed_sequence", watermark)
  local exchanges = {}
  for _, message in ipairs(messages) do
    for _, id in ipairs(message.exchange_ids) do
      local exchange = conversation.exchange_by_id[id]
      if exchange.settled_sequence and exchange.settled_sequence > watermark then
        exchanges[id] = { id = id, message_id = exchange.message_id, tool_call_id = exchange.tool_call_id, tool_name = exchange.tool_name,
          arguments = exchange.arguments, status = "call_completed" }
      else
        exchanges[id] = exchange
      end
    end
  end
  local accepted = {
    head = op.history_id, branch = domain.branch(conversation.message_by_id, op.history_id), last_sequence = watermark,
    provenance = { provider = op.provenance_provider }, initial_epoch_id = conversation.initial_epoch_id,
    message_by_id = conversation.message_by_id, messages = messages, exchange_by_id = exchanges, turn_by_id = conversation.turn_by_id,
    compactions = through(conversation.compactions, "terminal_sequence", watermark),
    response_usages = through(conversation.response_usages, "sequence", watermark),
    notice_facts = through(conversation.notice_facts, "sequence", watermark),
  }
  local context = M.context(accepted, { history_cutoff = op.history_cutoff,
    provider = op.provider, model = op.model, view = "history" })
  if context.history_length ~= op.history_cutoff then return nil, { code = "compaction_prefix_incomplete" } end
  if context.compaction then
    context.tail_messages = {}
    for index = context.compaction.history_cutoff + 1, #context.messages do
      context.tail_messages[#context.tail_messages + 1] = domain.copy(context.messages[index])
    end
  end
  return { context = context, request = compaction_request(op) }
end

return M
