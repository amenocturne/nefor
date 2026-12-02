local domain = require("libs.conversation-manager.domain")
local chat_text = require("nefor.chat_text")
local history_path = require("nefor.history_path")
local model_context = require("libs.model-context")
local images = require("libs.conversation-manager.image-occurrences")

local completed_text = require("nefor.completed_text_projection")

local M = {}

local function projected_exchange(exchange, omit_settlement_body)
  local projected = {
    id = exchange.id,
    tool_call_id = exchange.tool_call_id,
    message_id = exchange.message_id,
    name = exchange.tool_name,
    status = exchange.status,
    arguments = domain.copy(exchange.arguments),
    completion_delivery = exchange.completion_delivery,
    allocation = exchange.allocation,
  }
  if not omit_settlement_body then
    projected.result = domain.copy(exchange.result)
    projected.error = domain.copy(exchange.error)
  end
  return projected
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
      elseif exchange.context_preview ~= nil then
        -- Backward-compatible read of older mixed rounds.
        by_exchange[id] = exchange.context_preview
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

local function projected_message(conversation, message, include_provider_context, tool_batches, display_tool_results)
  local chunks = domain.copy(message.chunks)
  local text = {}
  local reasoning = {}
  local structured = {}
  local tool_calls = {}
  for _, chunk in ipairs(chunks) do
    if chunk.kind == "text" and type(chunk.data) == "string" then text[#text + 1] = chunk.data end
    if chunk.kind == "reasoning" and type(chunk.data) == "string" then reasoning[#reasoning + 1] = chunk.data end
    if chunk.kind == "structured" then
      if display_tool_results and model_context.is_image_media(chunk.data) then
        chunk.data = images.image_metadata(chunk.data)
      end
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
  local tool_image_media_type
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
      -- The provider reads the image from local canonical context. Display
      -- projections keep the media type without copying the image body.
      if display_tool_results and (model_context.is_image_media(content)
          or model_context.is_image_reference(content) or images.is_image_metadata(content)) then
        tool_image_media_type, content = content.media_type, nil
      else
        content = domain.copy(content)
      end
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
    history_id = domain.copy(message.history_id),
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
    tool_image_media_type = tool_image_media_type,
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
  return history_path.is_prefix(message.history_id, conversation.head)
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

  local content
  if exchange.allocation == "continuation" then
    content = continuation_contents(conversation, exchange.message_id)[exchange.id]
  else
    content = settlement_content(exchange)
  end
  if type(content) ~= "string" then return nil, "unsupported_tool_result_text" end
  return content, nil, exchange.full_tool_output_path
end

-- A rewind snapshot already describes the canonical active branch. The lead
-- uses those same records, including provider context, rather than a second
-- history in the delta.
function M.context_messages_from_projection(messages)
  local out = {}
  for _, message in ipairs(messages) do
    if domain.is_context_message(message) then out[#out + 1] = provider_message(domain.copy(message)) end
  end
  return out
end

local function compaction_request(compaction)
  return {
    request_id = compaction.request_id,
    history_cutoff = compaction.history_cutoff,
    history_id = domain.copy(compaction.history_id),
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
    if compaction.status == "completed" and history_path.is_prefix(compaction.history_id, conversation.head) then
      if (compaction.terminal_sequence or 0) > cutoff then
        cutoff = compaction.terminal_sequence or 0
        latest = compaction.optional_usage and { sequence = cutoff, history_id = compaction.history_id,
          provider = compaction.provider, model = compaction.model, latest_response_usage = compaction.optional_usage } or nil
      end
    end
  end
  local function consider(usage)
    if (provider == nil or (usage.provider == provider and usage.model == model))
        and usage.sequence > cutoff and history_path.is_prefix(usage.history_id, conversation.head)
        and (not latest or usage.sequence > latest.sequence) then latest = usage end
  end
  for _, usage in ipairs(conversation.response_usages or {}) do consider(usage) end
  for _, message in ipairs(conversation.messages) do
    local terminal = message.terminal or {}
    local measured = require("nefor.context_usage").measurement(terminal.latest_response_usage)
    if message.status == "completed" and message.visibility ~= "discarded" and measured then
      local turn = message.turn_id and conversation.turn_by_id[message.turn_id]
      consider({ history_id = message.history_id, sequence = message.completed_sequence,
        provider = terminal.provider or (turn and turn.provenance.provider) or conversation.provenance.provider,
        model = terminal.model, latest_response_usage = measured })
    end
  end
  if latest and provider and (latest.provider ~= provider or latest.model ~= model) then return nil end
  return domain.copy(latest)
end

local function conversation_projection(conversation, include_provider_context, display_tool_results)
  if not conversation then return nil end
  local messages, active_message_ids, active_turn_ids, tool_batches = {}, {}, {}, {}
  for _, message in ipairs(conversation.messages) do
    if active_message(conversation, message) then
      messages[#messages + 1] = projected_message(
        conversation, message, include_provider_context, tool_batches, display_tool_results)
      active_message_ids[message.id] = true
      if message.turn_id then active_turn_ids[message.turn_id] = true end
    end
  end
  local exchanges = {}
  for _, exchange in ipairs(conversation.exchanges) do
    if active_message_ids[exchange.message_id] then
      exchanges[#exchanges + 1] = projected_exchange(exchange, display_tool_results and (exchange.allocation == "continuation" or model_context.is_image_media(exchange.result)))
    end
  end
  local turns = {}
  for _, turn in ipairs(conversation.turns) do
    if active_turn_ids[turn.id] then turns[#turns + 1] = domain.copy(turn) end
  end
  local compactions = {}
  for _, compaction in ipairs(conversation.compactions) do
    if history_path.is_prefix(compaction.history_id, conversation.head) then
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
    response_usage = latest_response(conversation, conversation.provenance.provider, conversation.provenance.model),
    policy_state = domain.policy_state(conversation, conversation.provenance.provider, conversation.provenance.model),
    pending_edit = domain.copy(conversation.pending_edit),
    history_head = domain.copy(conversation.head),
    terminal = domain.copy(conversation.terminal),
    last_sequence = conversation.last_sequence,
    watermark = conversation.last_sequence,
  }
end

function M.conversation(conversation, include_provider_context)
  return conversation_projection(conversation, include_provider_context)
end

function M.transcript(conversation)
  return conversation_projection(conversation, false, true)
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
        and history_path.is_prefix(candidate.history_id, conversation.head)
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
    history_id = domain.copy(conversation.head),
    policy_state = domain.policy_state(conversation, options.provider, options.model),
    latest_response_usage = (function()
      local usage = latest_response(conversation, options.provider, options.model)
      return usage and usage.latest_response_usage or nil
    end)(),
    pending_compaction = (function()
      for _, op in ipairs(conversation.compactions) do
        if op.status == "pending" then return public_compaction(op, false) end
      end
    end)(),
  }
end

-- A settlement can release an already-closed tool message, including a
-- continuation sibling. Update those messages in place to retain history order.
local function release_in_batch(change, conversation, assistant, tool_batches, settlement)
  if assistant.status == "open" or not in_model_history(conversation, assistant) then return end
  local ids, updates = {}, {}
  for i = #conversation.messages, 1, -1 do
    local message = conversation.messages[i]
    if message == assistant then break end
    local exchange = conversation.exchange_by_id[message.tool_exchange_id]
    if exchange and exchange.message_id == assistant.id
        and (not settlement or exchange == settlement or exchange.allocation == "continuation")
        and in_model_history(conversation, message) and tool_result_ready(conversation, exchange, message) then
      ids[#ids + 1] = exchange.tool_call_id
      if exchange.allocation == "continuation" or exchange == settlement then
        updates[#updates + 1] = projected_message(conversation, message, true, tool_batches, true)
      end
    end
  end
  if #ids > 0 then change.tool_result_ready_ids = ids end
  if #updates > 0 then change.context_message_updates = updates end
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
    head = op.history_id, last_sequence = watermark,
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

local function change_for(after, event, previous_tool_call_id, encode_completed_text)
  local kind = event.kind
  local change = {
    kind = kind, turn_id = event.turn_id, run_id = event.run_id,
    actor_id = event.actor_id,
  }
  if not change.turn_id then
    local message = event.message_id and after.message_by_id[event.message_id] or nil
    if not message and event.exchange_id then
      local exchange = after.exchange_by_id[event.exchange_id]
      message = exchange and after.message_by_id[exchange.message_id] or nil
    end
    change.turn_id = message and message.turn_id or nil
  end
  if change.turn_id then
    local turn = after.turn_by_id[change.turn_id]
    change.run_id = change.run_id or (turn and turn.run_id or nil)
    change.actor_id = change.actor_id or (turn and turn.actor_id or nil)
  end
  if kind == "created" then
    change.kind = "conversation_created"
    change.conversation = M.conversation(after)
  elseif kind == "message_started" or kind == "message_completed" or kind == "message_interrupted" then
    local message = after.message_by_id[event.message_id]
    local tool_batches = {}
    change.message = projected_message(after, message, false, tool_batches, true)
    if kind == "message_completed" and encode_completed_text then
      change.completed_text_message = encode_completed_text(change.message)
      if change.completed_text_message then
        change.message = nil
        return change
      end
    end
    if kind ~= "message_started" then
      change.context_messages = { domain.copy(change.message) }
      if in_model_history(after, message) then
        local exchange = after.exchange_by_id[message.tool_exchange_id]
        if exchange and in_model_history(after, after.message_by_id[exchange.message_id])
            and tool_result_ready(after, exchange, message) then
          change.tool_result_ready_ids = { exchange.tool_call_id }
        elseif #message.exchange_ids > 0 then
          release_in_batch(change, after, message, tool_batches)
        end
      end
    end
  elseif kind == "content_chunk_appended" then
    change.message_id = event.message_id
    change.chunk = domain.copy(event.chunk)
    if change.chunk.kind == "structured" and model_context.is_image_media(change.chunk.data) then
      change.chunk.data = images.image_metadata(change.chunk.data)
    end
  elseif kind:sub(1, 5) == "tool_" then
    local exchange = after.exchange_by_id[event.exchange_id]
    -- Prepared continuation ends are not display text; only the batch
    -- release can publish the exact render.
    change.exchange = projected_exchange(exchange, exchange.allocation == "continuation" or model_context.is_image_media(exchange.result))
    if kind == "tool_result_recorded" or kind == "tool_error_recorded" then
      release_in_batch(change, after, after.message_by_id[exchange.message_id], {}, exchange)
    elseif kind == "tool_call_completed" and previous_tool_call_id ~= exchange.tool_call_id then
      change.previous_tool_call_id = previous_tool_call_id
    end
  elseif kind == "retry_started" then
    change.retry = domain.copy(after.retries[#after.retries])
  elseif kind == "turn_started" then
    local turn = after.turn_by_id[event.turn_id]
    change.provenance = domain.copy(turn and turn.provenance or {})
  elseif kind:sub(1, 5) == "turn_" then
    local turn = after.turn_by_id[event.turn_id]
    change.kind = kind
    change.turn_id = turn.id
    change.run_id = turn.run_id
    change.actor_id = turn.actor_id
    change.message_start = turn.message_start
    change.message_end = turn.message_end
    change.watermark = turn.sequence_end or event.sequence
    change.terminal = domain.copy(turn.terminal)
  elseif kind:sub(1, #"context_compaction") == "context_compaction" then
    local compaction = after.compaction_by_id[event.request_id]
    change.kind = kind:gsub("_requested$", "_pending")
    change.compaction = public_compaction(compaction, false)
    change.request_id = event.request_id
  elseif kind:sub(1, #"context_notice_") == "context_notice_" then
    change.notice = domain.copy(after.notice_by_id[event.notice_id])
    change.request_id = event.request_id
    change.policy_state = domain.policy_state(after, event.provider, event.model)
    if kind == "context_notice_appended" then
      change.message = provider_message(projected_message(after, after.message_by_id[event.message_id], true, {}, true))
      change.context_messages = { domain.copy(change.message) }
    end
  elseif kind == "response_usage_recorded" then
    change.response_usage = latest_response(after, after.provenance.provider, after.provenance.model)
  elseif kind == "provenance_updated" then
    change.provenance = domain.copy(after.provenance)
  elseif kind:sub(1, 13) == "conversation_" then
    change.status = after.status
    change.terminal = domain.copy(after.terminal)
  end
  return change
end

function M.change(after, event, previous_tool_call_id)
  return change_for(after, event, previous_tool_call_id)
end

local function carries_tool_text(message)
  return message and message.role == "tool" and message.tool_allocation == "continuation"
    and type(message.content) == "string"
end

local function visit_change_messages(change, visit)
  if change.message ~= nil then
    if type(change.message) ~= "table" then return false end
    visit(change.message, "message", 1)
  end
  for _, field in ipairs({ "context_messages", "context_message_updates" }) do
    local messages = change[field]
    if messages ~= nil then
      if type(messages) ~= "table" then return false end
      for index, message in ipairs(messages) do
        if type(message) ~= "table" then return false end
        visit(message, field, index)
      end
    end
  end
  return true
end

-- The producer knows that these values are already derivable from recorded
-- facts. Preserve the ordered releases and all non-body metadata on the wire.
function M.wire_change(after, event, previous_tool_call_id)
  local change = change_for(after, event, previous_tool_call_id, completed_text.encode_message)
  visit_change_messages(change, function(message)
    if carries_tool_text(message) then
      message.content, message.text, message.display_text = nil, nil, nil
      message.tool_text_ref = true
    end
  end)
  return change
end

-- The marker may arrive after more facts (including a rewind). Capture only
-- the rendered tool text, from the fold at the triggering fact's sequence.
function M.capture_tool_text(after, event)
  local kind = event.kind
  if kind == "message_completed" or kind == "message_interrupted" then
    local message = after.message_by_id[event.message_id]
    if not message or (message.role ~= "tool" and #message.exchange_ids == 0) then return nil end
  elseif kind ~= "tool_result_recorded" and kind ~= "tool_error_recorded" then
    return nil
  end
  local change = change_for(after, event)
  local captured = { kind = change.kind, layout = {}, messages = {}, text_count = 0, slot_count = 0,
    ready_ids = change.tool_result_ready_ids }
  visit_change_messages(change, function(message, field, index)
    local text = carries_tool_text(message)
    local slots = captured.layout[field] or {}
    slots[index] = { id = message.id, text = text == true }
    captured.layout[field] = slots
    captured.slot_count = captured.slot_count + 1
    if text then
      captured.messages[message.id] = { content = message.content, text = message.text, display_text = message.display_text }
      captured.text_count = captured.text_count + 1
    end
  end)
  return captured.text_count > 0 and captured or nil
end

function M.resolve_tool_text(change, captured)
  if captured and captured.kind ~= change.kind then return nil end
  local references, legacy, slots_seen, unmatched = 0, 0, 0, false
  local valid = visit_change_messages(change, function(message, field, index)
    slots_seen = slots_seen + 1
    local slots = captured and captured.layout[field]
    local expected = slots and slots[index]
    if captured and (not expected or message.id ~= expected.id) then unmatched = true; return end
    if message.tool_text_ref == true then
      references = references + 1
      if not expected or not expected.text or message.content ~= nil
          or message.text ~= nil or message.display_text ~= nil then unmatched = true end
    elseif expected and expected.text then
      local body = captured.messages[expected.id]
      if message.content == body.content and message.text == body.text and message.display_text == body.display_text then
        legacy = legacy + 1
      else
        unmatched = true
      end
    end
  end)
  -- Validate every ordered release slot, not just those containing text.
  -- A partially received marker must not spend any captured text.
  if not valid or unmatched then return nil end
  if not captured then return change, false end
  if slots_seen ~= captured.slot_count or not domain.equal(change.tool_result_ready_ids, captured.ready_ids) then return nil end
  if legacy == captured.text_count and references == 0 then return change, true end
  if references ~= captured.text_count or legacy ~= 0 then return nil end
  change = domain.copy(change)
  visit_change_messages(change, function(message)
    if message.tool_text_ref ~= true then return end
    local body = captured.messages[message.id]
    message.content, message.text, message.display_text = body.content, body.text, body.display_text
    message.tool_text_ref = nil
  end)
  return change, true
end

-- Facts may be ahead of a marker. Retire only sequences that have fallen
-- behind ordered delta delivery, or the matching capture just consumed.
function M.retire_tool_text(by_sequence, sequence, consumed)
  if not by_sequence then return end
  for earlier in pairs(by_sequence) do
    if earlier < sequence or (consumed and earlier == sequence) then by_sequence[earlier] = nil end
  end
end

return M
