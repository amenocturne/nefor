local M = {}
local copy = require("nefor.json_copy").copy
local model_context = require("libs.model-context")
local tool_protocol = require("nefor.tool_protocol")
local tool_error_prefix = "[tool error] "

function M.tool_context_entry(message)
  local value = message.content
  if tool_protocol.has_error(message) then value = tool_error_prefix .. message.error end
  return {value = value, original_size = message.original_size, output_path = message.output_path}
end

local function content_chunk(content)
  if content == nil or content == "" then return nil end
  if type(content) == "string" then return { kind = "text", data = content } end
  return { kind = "structured", data = copy(content) }
end

local function universal_arguments(arguments)
  if type(arguments) ~= "string" then return copy(arguments) end
  if type(nefor) == "table" and type(nefor.json) == "table"
      and type(nefor.json.decode) == "function" then
    local ok, decoded = pcall(nefor.json.decode, arguments)
    if ok then return copy(decoded) end
  end
  return arguments
end

function M.new(options)
  options = options or {}
  assert(type(options.conversation_id) == "string" and options.conversation_id ~= "",
    "conversation facts need an explicit conversation_id")
  assert(type(options.emit) == "function", "conversation facts need an emit function")

  local conversation_id = options.conversation_id
  local turn_id = assert(options.turn_id, "conversation facts need a turn_id")
  local provenance = copy(options.provenance or {})
  local emit_fact = options.emit
  local event_sequence = 0
  local message_sequence = 0
  local retry_sequence = 0
  local exchanges = {}
  local turn_terminal = false

  local function emit_event(kind, fields, event_turn_id)
    if turn_terminal then return false end
    event_sequence = event_sequence + 1
    local fact_turn_id = event_turn_id
    if fact_turn_id == false then fact_turn_id = nil end
    local fact = {
      event_id = conversation_id .. ":" .. turn_id .. ":event:" .. tostring(event_sequence),
      conversation_id = conversation_id,
      kind = kind,
      turn_id = fact_turn_id,
      run_id = provenance.run_id,
      actor_id = provenance.actor_id,
    }
    for key, value in pairs(fields or {}) do fact[key] = copy(value) end
    emit_fact(fact)
    if kind == "turn_completed" or kind == "turn_interrupted" or kind == "turn_failed" then
      turn_terminal = true
    end
    return true, fact.event_id
  end

  local function emit(kind, fields)
    return emit_event(kind, fields, turn_id)
  end

  local function next_message_id()
    message_sequence = message_sequence + 1
    return conversation_id .. ":" .. turn_id .. ":message:" .. tostring(message_sequence)
  end

  local function record_tool_calls(message_id, calls, event_turn_id)
    if event_turn_id == nil then event_turn_id = turn_id end
    for index, raw_call in ipairs(calls or {}) do
      local fn = type(raw_call["function"]) == "table" and raw_call["function"] or {}
      local call_id = raw_call.id or (message_id .. ":tool:" .. tostring(index))
      local tool_name = raw_call.name or fn.name
      local arguments = universal_arguments(raw_call.args or raw_call.arguments or fn.arguments)
      local exchange_id = message_id .. ":exchange:" .. tostring(index)
      exchanges[call_id] = exchange_id
      emit_event("tool_exchange_started", {
        exchange_id = exchange_id,
        message_id = message_id,
        tool_call_id = call_id,
        tool_name = tool_name,
      }, event_turn_id)
      emit_event("tool_call_fragment_appended", {
        exchange_id = exchange_id,
        fragment = { arguments = copy(arguments) },
      }, event_turn_id)
      emit_event("tool_call_completed", {
        exchange_id = exchange_id,
        call = { tool_call_id = call_id, name = tool_name, arguments = copy(arguments) },
      }, event_turn_id)
    end
  end

  local recorder = { conversation_id = conversation_id }

  function recorder:create(created_provenance)
    return emit("created", { provenance = created_provenance or {} })
  end

  function recorder:start_turn()
    return emit("turn_started", { provenance = provenance })
  end

  -- Authored history is initial conversation state, not part of the live turn
  -- that follows it. Record it without a turn id so a provider can rebuild the
  -- same context from canonical facts without MAG retaining another transcript.
  local function settle_tool(message, event_turn_id, allocation)
    local exchange_id = exchanges[message.tool_call_id]
    if not exchange_id then return end
    local fields = {
      exchange_id = exchange_id,
      completion_delivery = message.completion_delivery,
      allocation = allocation,
      original_size = allocation and message.original_size or nil,
      output_path = allocation and message.output_path or nil,
      context_budget = allocation and message.context_budget or nil,
    }
    if not tool_protocol.has_error(message) then
      local path = message.full_tool_output_path
      if allocation and type(path) == "string" and path ~= "" then
        fields.full_tool_output_path = path
      end
      fields.result = message.content
      if allocation and type(fields.result) == "string" then
        fields.original_size = fields.original_size or #fields.result
      end
      local _, event_id = emit_event("tool_result_recorded", fields, event_turn_id)
      return event_id, exchange_id
    else
      fields.error = message.error
      local prefixed = type(message.error) == "string" and tool_error_prefix .. message.error or nil
      if (allocation and prefixed)
          or (prefixed ~= nil and message.content == prefixed) then
        fields.error_format = "prefixed"
        if allocation then
          -- The prefix counted toward the old budget and marker offsets. Save
          -- the ends of that body, leaving batch allocation to projection.
          local retained, original_size = model_context.prepare_text(prefixed)
          if original_size then
            fields.error = retained:sub(#tool_error_prefix + 1)
            fields.original_size = fields.original_size or original_size
          end
        end
      elseif message.content == message.error then
        fields.error_format = "verbatim"
      else
        -- Authored messages can have a separately supplied provider body.
        fields.error_content = message.content
      end
      emit_event("tool_error_recorded", fields, event_turn_id)
    end
  end

  function recorder:seed_message(message)
    if type(message) ~= "table" or type(message.role) ~= "string" then return nil end
    local message_id = next_message_id()
    emit_event("message_started", {
      message_id = message_id,
      role = message.role,
      tool_call_id = message.tool_call_id,
      name = message.name,
    }, nil)
    if message.role == "tool" then
      settle_tool(message, nil)
    else
      local chunk = content_chunk(message.content)
      if chunk then emit_event("content_chunk_appended", { message_id = message_id, chunk = chunk }, nil) end
      if message.role == "assistant" then record_tool_calls(message_id, message.tool_calls, false) end
    end
    emit_event("message_completed", { message_id = message_id, completion = {} }, nil)
    return message_id
  end

  -- Successful response occupancy also exists when a malformed call produces
  -- no completed assistant message. Keep that measurement on the same authority.
  function recorder:response_usage(request_id, provider, model, measurement)
    if not require("nefor.context_usage").measurement(measurement) then return false end
    return emit("response_usage_recorded", { request_id = request_id,
      provider = provider, model = model, latest_response_usage = copy(measurement) })
  end

  function recorder:start_message(role, fields)
    local message_id = next_message_id()
    local started = { message_id = message_id, role = role }
    for key, value in pairs(fields or {}) do started[key] = copy(value) end
    emit("message_started", started)
    return message_id
  end

  -- Visibility is the message's transcript disposition. It may be declared when
  -- a message starts, or narrowed to "diagnostic" exactly once at the message's
  -- terminal fact — a provider round is only known to be a rejected attempt
  -- after its content has already streamed.
  local function visibility_of(message)
    local declared = type(message) == "table" and message.visibility or nil
    if declared == "diagnostic" or declared == "discarded" or declared == "transcript" then
      return declared
    end
    return nil
  end

  function recorder:content(message_id, kind, data)
    if data == nil or data == "" then return false end
    return emit("content_chunk_appended", {
      message_id = message_id,
      chunk = { kind = kind, data = data },
    })
  end

  function recorder:finish_message(message_id, message, completion)
    message = message or {}
    if message.role == "assistant" then
      record_tool_calls(message_id, message.tool_calls)
    end
    completion = completion or {}
    return emit("message_completed", {
      message_id = message_id,
      completion = completion.completion or {},
      provider_context = type(completion.provider_context) == "table"
        and copy(completion.provider_context) or nil,
      model = completion.model,
      duration_ms = completion.duration_ms,
      usage = completion.usage,
      finish_reason = completion.finish_reason,
      visibility = visibility_of(message),
    })
  end

  function recorder:interrupt_message(message_id, detail, visibility)
    return emit("message_interrupted", {
      message_id = message_id,
      detail = detail or {},
      visibility = visibility_of({ visibility = visibility }),
    })
  end

  function recorder:message(message, completion, allocation, capture_tool_identity)
    if type(message) ~= "table" or type(message.role) ~= "string" then return nil end
    local message_id = self:start_message(message.role, {
      tool_call_id = message.tool_call_id,
      name = message.name,
      submission_ids = message.submission_ids,
      input_cause = message.input_cause,
      delivery_id = message.delivery_id,
      authored_prompt = message.authored_prompt,
      visibility = visibility_of(message),
    })
    local result_event_id, exchange_id
    if message.role == "tool" then
      result_event_id, exchange_id = settle_tool(message, turn_id, allocation)
    else
      local chunk = content_chunk(message.content)
      if chunk then self:content(message_id, chunk.kind, chunk.data) end
    end
    local _, message_event_id = self:finish_message(message_id, message, completion)
    if capture_tool_identity and allocation == "continuation" and result_event_id and message_event_id then
      -- Merely names the actual emitted writes. It is not a storage receipt.
      return message_id, { exchange_id = exchange_id, message_id = message_id,
        result_event_id = result_event_id, message_event_id = message_event_id }
    end
    return message_id
  end

  function recorder:start_tool_exchange(message_id, exchange_id, tool_call_id, tool_name)
    exchanges[tool_call_id] = exchange_id
    return emit("tool_exchange_started", {
      exchange_id = exchange_id,
      message_id = message_id,
      tool_call_id = tool_call_id,
      tool_name = tool_name,
    })
  end

  function recorder:append_tool_arguments(exchange_id, arguments)
    return emit("tool_call_fragment_appended", {
      exchange_id = exchange_id,
      fragment = { arguments = copy(arguments) },
    })
  end

  function recorder:complete_tool_call(exchange_id, tool_call_id, tool_name, arguments)
    exchanges[tool_call_id] = exchange_id
    return emit("tool_call_completed", {
      exchange_id = exchange_id,
      call = {
        tool_call_id = tool_call_id,
        name = tool_name,
        arguments = copy(arguments),
      },
    })
  end

  function recorder:record_tool_result(exchange_id, result)
    return emit("tool_result_recorded", {
      exchange_id = exchange_id,
      result = copy(result),
    })
  end

  function recorder:record_tool_error(exchange_id, error)
    return emit("tool_error_recorded", {
      exchange_id = exchange_id,
      error = copy(error),
    })
  end

  function recorder:retry(reason, retry_provenance)
    retry_sequence = retry_sequence + 1
    emit("retry_started", {
      retry_id = conversation_id .. ":" .. turn_id .. ":retry:" .. tostring(retry_sequence),
      reason = reason,
      provenance = retry_provenance or {},
    })
  end

  function recorder:complete_turn(detail)
    return emit("turn_completed", { detail = detail or {} })
  end

  function recorder:interrupt_turn(detail)
    return emit("turn_interrupted", { detail = detail or {} })
  end

  function recorder:fail_turn(detail)
    return emit("turn_failed", { detail = detail or {} })
  end

  return recorder
end

return M
