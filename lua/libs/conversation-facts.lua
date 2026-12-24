-- Writes down a turn of an agent, as facts for conversation-manager.
--
-- Whoever runs the turn makes one of these (nodes/turn/ of the example agent) and tells it
-- what happens, in order: a message starts, some text of it comes, a tool returns. It gives
-- everything its id and hands each fact to `emit`. What the facts mean is in
-- conversation-manager/domain.lua.

local context_usage = require("nefor.context_usage")
local model_context = require("libs.model-context")
local tool_protocol = require("nefor.tool_protocol")

local M = {}

local ERROR_PREFIX = "[tool error] "

-- What a message of the role tool says to the model, as model-context.lua takes it to share
-- the room among several.
function M.tool_context_entry(message)
  local value = message.content
  if tool_protocol.has_error(message) then value = ERROR_PREFIX .. message.error end
  return { value = value, original_size = message.original_size, output_path = message.output_path }
end

-- The arguments of a call. OpenAI writes them as JSON text, inside of `function`.
local function arguments_of(call)
  local arguments = call.args or call.arguments or (call["function"] or {}).arguments
  if type(arguments) ~= "string" then return arguments end
  return nefor.json.decode(arguments) or arguments
end

-- `options`:
--
--   conversation_id, turn_id   where the turn is
--   provenance                 who runs it: `run_id`, `actor_id`, and the model
--   emit(fact)                 sends a fact to conversation-manager
function M.new(options)
  local conversation_id, turn_id = options.conversation_id, options.turn_id
  local provenance = options.provenance or {}
  local prefix = conversation_id .. ":" .. turn_id
  local facts, messages, retries = 0, 0, 0 -- how many there were, for their ids
  local exchange_of = {} -- by the id of the call
  local ended = false
  local recorder = {}

  -- `turn` is nil for what isn't a part of the turn.
  local function record(turn, kind, fact)
    if ended then return end
    facts = facts + 1
    fact.kind, fact.event_id = kind, prefix .. ":event:" .. facts
    fact.conversation_id, fact.turn_id = conversation_id, turn
    fact.run_id, fact.actor_id = provenance.run_id, provenance.actor_id
    options.emit(fact)
  end

  -- === The turn ===

  -- A new conversation, before its first turn. The one of the session is there already.
  function recorder:create(who)
    record(turn_id, "created", { provenance = who })
  end

  function recorder:start_turn()
    record(turn_id, "turn_started", { provenance = provenance })
  end

  -- The person switched models in the middle of the turn.
  function recorder:select_generation_pair(provider, model)
    record(turn_id, "generation_pair_selected", { provider = provider, model = model })
  end

  -- The provider starts over. `about` is what it said of that.
  function recorder:retry(reason, about)
    retries = retries + 1
    record(turn_id, "retry_started", { retry_id = prefix .. ":retry:" .. retries, reason = reason, provenance = about })
  end

  -- How full the model's context was with an answer that isn't recorded, because its calls
  -- couldn't be read. Any other answer has this in its message_completed.
  function recorder:response_usage(request_id, provider, model, measurement)
    if not context_usage.measurement(measurement) then return end
    record(turn_id, "response_usage_recorded", { request_id = request_id, provider = provider, model = model,
      latest_response_usage = measurement })
  end

  -- Nothing is recorded of the turn after its end.
  local function end_turn(kind, detail)
    record(turn_id, kind, { detail = detail or {} })
    ended = true
  end
  function recorder:complete_turn(detail) end_turn("turn_completed", detail) end
  function recorder:interrupt_turn(detail) end_turn("turn_interrupted", detail) end
  function recorder:fail_turn(detail) end_turn("turn_failed", detail) end

  -- === A message in pieces, as a provider streams it ===

  local function start_message(turn, role, fact)
    messages = messages + 1
    fact.message_id, fact.role = prefix .. ":message:" .. messages, role
    record(turn, "message_started", fact)
    return fact.message_id
  end

  local function content(turn, message_id, kind, data)
    if data == nil or data == "" then return end
    record(turn, "content_chunk_appended", { message_id = message_id, chunk = { kind = kind, data = data } })
  end

  local function start_call(turn, message_id, exchange_id, call_id, name)
    exchange_of[call_id] = exchange_id
    record(turn, "tool_exchange_started", { exchange_id = exchange_id, message_id = message_id,
      tool_call_id = call_id, tool_name = name })
  end

  local function complete_call(turn, exchange_id, call_id, name, arguments)
    record(turn, "tool_call_completed", { exchange_id = exchange_id,
      call = { tool_call_id = call_id, name = name, arguments = arguments } })
  end

  -- `about` is what the provider said of the answer: `model`, `duration_ms`, `usage`,
  -- `finish_reason`, `completion` and `provider_context`.
  local function finish_message(turn, message_id, message, about)
    for i, call in ipairs(message.tool_calls or {}) do
      local id, name = call.id, call.name or (call["function"] or {}).name
      local exchange_id = message_id .. ":exchange:" .. i
      start_call(turn, message_id, exchange_id, id, name)
      complete_call(turn, exchange_id, id, name, arguments_of(call))
    end
    about = about or {}
    record(turn, "message_completed", { message_id = message_id, visibility = message.visibility,
      model = about.model, duration_ms = about.duration_ms, usage = about.usage, finish_reason = about.finish_reason,
      completion = about.completion or {}, provider_context = about.provider_context })
  end

  -- Returns the id of the message, for the functions below.
  function recorder:start_message(role)
    return start_message(turn_id, role, {})
  end

  function recorder:content(message_id, kind, data)
    content(turn_id, message_id, kind, data)
  end

  -- `message.tool_calls` are the calls that the answer ends with.
  function recorder:finish_message(message_id, message, about)
    finish_message(turn_id, message_id, message, about)
  end

  -- `visibility` is "discarded" for an attempt that the provider gave up.
  function recorder:interrupt_message(message_id, detail, visibility)
    record(turn_id, "message_interrupted", { message_id = message_id, detail = detail or {}, visibility = visibility })
  end

  -- A tool that the provider runs itself, while it answers.
  function recorder:start_tool_exchange(message_id, exchange_id, call_id, name)
    start_call(turn_id, message_id, exchange_id, call_id, name)
  end

  function recorder:complete_tool_call(exchange_id, call_id, name, arguments)
    complete_call(turn_id, exchange_id, call_id, name, arguments)
  end

  function recorder:record_tool_result(exchange_id, result)
    record(turn_id, "tool_result_recorded", { exchange_id = exchange_id, result = result })
  end

  function recorder:record_tool_error(exchange_id, error)
    record(turn_id, "tool_error_recorded", { exchange_id = exchange_id, error = error })
  end

  -- === A whole message ===

  -- A result that the conversation begins with. The model reads all of it.
  local function seed_result(message)
    local fact = { exchange_id = exchange_of[message.tool_call_id] }
    if tool_protocol.has_error(message) then
      fact.error, fact.error_content = message.error, message.content
      return record(nil, "tool_error_recorded", fact)
    end
    fact.result = message.content
    record(nil, "tool_result_recorded", fact)
  end

  -- What a tool returned. The names are explained in conversation-manager/domain.lua.
  local function settle_call(turn, message)
    if not turn then return seed_result(message) end
    local fact = { exchange_id = exchange_of[message.tool_call_id], completion_delivery = message.completion_delivery,
      allocation = "continuation", original_size = message.original_size, output_path = message.output_path,
      context_budget = message.context_budget }
    if tool_protocol.has_error(message) then
      -- The model reads the prefix too, so it counts when a long error gets cut.
      local kept, size = model_context.prepare_text(ERROR_PREFIX .. message.error)
      fact.error, fact.error_format = kept:sub(#ERROR_PREFIX + 1), "prefixed"
      fact.original_size = fact.original_size or size
      return record(turn, "tool_error_recorded", fact)
    end
    fact.result, fact.full_tool_output_path = message.content, message.full_tool_output_path
    if type(message.content) == "string" then fact.original_size = fact.original_size or #message.content end
    record(turn, "tool_result_recorded", fact)
  end

  local function whole_message(turn, message)
    local id = start_message(turn, message.role, {
      tool_call_id = message.tool_call_id, name = message.name, visibility = message.visibility,
      submission_ids = message.submission_ids, input_cause = message.input_cause,
      delivery_id = message.delivery_id, authored_prompt = message.authored_prompt,
    })
    if message.role == "tool" then settle_call(turn, message)
    elseif type(message.content) == "string" then content(turn, id, "text", message.content)
    else content(turn, id, "structured", message.content) end
    finish_message(turn, id, message)
  end

  -- What the conversation begins with, before its first turn.
  function recorder:seed_message(message)
    whole_message(nil, message)
  end

  function recorder:message(message)
    whole_message(turn_id, message)
  end

  return recorder
end

return M
