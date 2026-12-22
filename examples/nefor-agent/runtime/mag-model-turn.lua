-- Model nodes share a recorder across rounds, not across turns. A manager
-- receipt is the only evidence that the next request can see a write.
--
--   input receipts -> preflight -> request -> assistant receipts -> tools or turn end
local events = require("runtime.mag-model-events")
local facts = require("libs.conversation-facts")
local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local usage = require("nefor.context_usage")
local json = require("nefor.json_copy")
local M = {}

function M.failure(message)
  return { constructor = "Error", value = {
    last_output = nefor.json.decode("null"),
    reason = { constructor = "ProviderError", value = {
      message = message, detail = { present = false, value = "" },
    } },
  } }
end

function M.optional(field)
  if type(field) == "string" then return field end
  if field and field.present then return field.value end
end

local function identifier(value)
  return type(value) == "string" and value ~= ""
end
M.identifier = identifier

function M.selection(value)
  if type(value) ~= "table" then return false end
  local effort = value.reasoning_effort
  return identifier(value.provider) and identifier(value.model)
    and type(effort) == "table" and type(effort.present) == "boolean" and type(effort.value) == "string"
    and type(value.provider_options) == "table" and not json.is_array(value.provider_options)
end

function M.list(value)
  if type(value) ~= "table" then return false end
  local count = 0
  for key in pairs(value) do
    if type(key) ~= "number" or key < 1 or key > #value or key % 1 ~= 0 then return false end
    count = count + 1
  end
  return count == #value
end

function M.normalize(result, observed, tools)
  local raw = result.tool_calls
  if raw ~= nil and not M.list(raw) then return nil, "invalid provider tool calls" end
  if not raw or #raw == 0 then raw = observed end
  if #raw == 0 then
    if result.finish_reason == "tool_calls" then return nil, "expected completed external tool calls" end
    return nil
  end
  local calls, seen = nefor.json.mark_array({}), {}
  for i, call in ipairs(raw) do
    if type(call) ~= "table" or not identifier(call.id) or seen[call.id]
        or (call.type and call.type ~= "function") or call.runtime_result ~= nil then
      return nil, "invalid or duplicate provider tool call at index " .. i
    end
    local fn = call["function"] or call
    if type(fn) ~= "table" or not identifier(fn.name) then return nil, "missing tool name" end
    if #tools.names == 0 then return nil, "unexpected external tool: " .. fn.name end
    local args = fn.args
    if args == nil then args = fn.arguments end
    if type(args) == "string" then
      args = nefor.json.decode(args)
      if args == nil then return nil, "invalid JSON arguments for " .. fn.name, true end
    end
    if type(args) ~= "table" or json.is_array(args) then
      return nil, "expected object arguments for " .. fn.name, true
    end
    seen[call.id] = true
    calls[i] = { id = call.id, name = fn.name, args = args }
  end
  return calls
end

local function open(node, fire, selection, policy, settings)
  node.visits = node.visits + 1
  local turn = { pending = {}, policy = policy, turn_id = settings.turn_id or ("turn:" .. node.visits),
    occurrence = settings.occurrence, compaction_policy = settings.compaction_policy }
  node.turn = turn
  local provenance = { run_id = fire.run_id, actor_id = fire.node_id,
    provider = selection.provider, model = selection.model, reasoning_effort = M.optional(selection.reasoning_effort),
    provider_options = selection.provider_options }
  turn.recorder = facts.new {
    conversation_id = node.id, turn_id = turn.turn_id, provenance = provenance,
    emit = function(fact)
      -- The manager already records measurements carried directly on provider events.
      if fact.kind == "response_usage_recorded" and fact.request_id == turn.managed_usage then return end
      turn.pending[fact.event_id] = fact.kind
      if fact.kind == "message_completed" or fact.kind == "generation_pair_selected" then
        turn.input_end = fact.event_id
      end
      local image = fact.kind == "tool_result_recorded" and fact.result
      local append_id
      if image and require("nefor.image_media").is_image_media(image) and not image.occurrence then
        append_id = require("core.envelope").uuid_lite()
      end
      node.publish(conversation.fact_append { fact = fact, image_append_id = append_id })
    end,
  }
  if node.visits == 1 then
    if not node.root then turn.recorder:create(provenance) end
    local system = settings.system or fire.params.system
    if identifier(system) then turn.recorder:seed_message { role = "system", content = system } end
  end
  turn.recorder:start_turn()
  return turn
end

function M.input(node, fire, selection, policy, messages, surface, settings)
  local turn = node.turn or open(node, fire, selection, policy, settings or {})
  local previous = turn.selection
  turn.phase, turn.fire, turn.selection = "input", fire, selection
  turn.surface = surface or turn.surface
  -- Self-compaction has already appended its tool messages. Their receipts
  -- are the input barrier when no following messages remain.
  if #messages > 0 then turn.input_end = nil end
  turn.watermark, turn.calls = nil, nil
  events.reset(turn)
  for _, message in ipairs(messages) do
    turn.recorder:message(message, nil, message.role == "tool" and "continuation" or nil)
  end
  -- The opening pair is already in turn_started. A switch belongs after
  -- the prior round's results so its receipt covers them even without a nudge.
  if previous and (previous.provider ~= selection.provider or previous.model ~= selection.model) then
    turn.recorder:select_generation_pair(selection.provider, selection.model)
  end
end

function M.stop(node, reason, interrupted, terminal)
  local turn = node.turn
  turn.result = M.failure(reason)
  turn.interruption = interrupted and reason or nil
  if turn.phase == "closing" then return end
  turn.phase = "closing"
  local function close()
    turn.awaiting_checkpoint = nil
    if turn.request then
      local id = turn.request
      turn.request = nil
      node.publish(provider.cancel_requested { conversation_id = node.id, request_id = id,
        provider = turn.selection.provider })
    end
    events.close(turn, reason)
    local detail = terminal or {}
    detail.reason = detail.reason or reason
    detail.error = detail.error or turn.firing_error
    if turn.measurement then
      detail.completion = { latest_response_usage = turn.measurement, provider = turn.selection.provider }
    end
    if turn.message then
      turn.recorder:interrupt_message(turn.message, detail)
      turn.message = nil
    end
    -- Close remaining calls before a reusable conversation continues.
    for _, call in ipairs(turn.calls or {}) do
      turn.recorder:message({ role = "tool", tool_call_id = call.id, name = call.name,
        error = "Tool result unavailable: " .. reason }, nil, "continuation")
    end
    turn.calls = nil
    if interrupted then turn.recorder:interrupt_turn(detail)
    else turn.recorder:fail_turn(detail) end
  end
  if not node.compaction then return close() end
  turn.awaiting_checkpoint = true
  node.compaction.cancel(node, close)
end

local function preflight(node, turn)
  local selection = turn.selection
  node.attempt = node.attempt + 1
  local id = node.prefix .. ":attempt:" .. node.attempt
  turn.phase, turn.attempt_id, turn.measurement = "preflight", id, nil
  local function current()
    return node.turn == turn and turn.phase == "preflight" and turn.attempt_id == id
  end
  local function invoke()
    if not current() then return end
    turn.phase, turn.request = "provider", id
    local context = turn.fire.context
    local invocation = context and {
      session_id = context.session_id, run_id = node.run_id, run_scope = context.scope,
      actor_id = node.node_id, model_actor_id = node.node_id, capability_id = id,
      principal = context.principal, conversation_id = node.id, root_conversation_id = context.conversation_id,
      turn_id = turn.turn_id, provider = selection.provider, model = selection.model,
    }
    node.publish(provider.invoke_requested {
      invocation = invocation,
      request_id = id, conversation_id = node.id, context_watermark = turn.watermark,
      provider = selection.provider, model = selection.model, approval_policy = turn.policy,
      reasoning_effort = M.optional(selection.reasoning_effort), provider_options = selection.provider_options,
      tools = turn.surface and turn.surface.names, tool_specs = turn.surface and turn.surface.specs,
      notice_id = turn.notice_id, epoch_id = turn.epoch_id,
    })
  end
  -- Disabled suppresses automatic compaction, not the model-view read or
  -- capability check needed to answer unsolicited self_compact calls.
  if not node.compaction then return invoke() end
  node.compaction.before(node, turn, invoke, function(reason)
    if node.turn ~= turn or turn.attempt_id ~= id or turn.phase == "closing" then return end
    -- Failure to admit a request is not a response from the provider.
    if current() then turn.firing_error = reason end
    M.stop(node, reason)
  end)
end

-- Only the failure description reaches the recorded terminal, never the
-- streamed result or the provider's context.
local failure_fields = { "error", "message", "code", "effects", "duration_ms" }

local function provider_stop(node, body, ending)
  local detail = {}
  for _, source in ipairs({ body, type(body.result) == "table" and body.result or {} }) do
    for _, key in ipairs(failure_fields) do
      if source[key] ~= nil then detail[key] = source[key] end
    end
  end
  local err = detail.error
  if type(err) == "table" then err = err.message or err.code end
  local interrupted = ending == "interrupted"
  if interrupted then node.turn.provider_interrupted = true end
  M.stop(node, tostring(detail.message or err or ending), interrupted, detail)
end

local function complete(node, body, actor, request, measurement)
  local turn = node.turn
  local result = body.result or body
  if type(result) ~= "table" then return M.stop(node, "invalid provider completion") end
  if result.finish_reason == "error" or result.finish_reason == "interrupted" then
    return provider_stop(node, body, result.finish_reason)
  end
  if node.compaction and turn.phase == "provider" then
    turn.phase = "delivery"
    return node.compaction.success(node, body, function(measured)
      if node.turn == turn and turn.phase == "delivery" then complete(node, body, actor, request, measured) end
    end)
  end
  events.close(turn, "provider completion ended before native tool execution completed")
  local calls, err, retry = actor.normalize(result, turn.observed, turn.surface)
  if retry and actor.retry then return actor.retry(node, turn, err) end
  if err then return M.stop(node, err) end
  local streamed = table.concat(turn.chunks)
  local text = result.text
  if text == nil or text == "" then text = streamed end
  local extends = type(text) == "string" and text:sub(1, #streamed) == streamed
  if not extends and (actor.kind ~= "mag.model_turn" or type(text) ~= "string") then
    return M.stop(node, "provider answer disagrees with streamed text")
  end
  -- A stock answer can differ from its live transcript. Only a genuine
  -- continuation adds content to the already recorded assistant message.
  local id = events.assistant(turn)
  if extends and #text > #streamed then turn.recorder:content(id, "text", text:sub(#streamed + 1)) end
  turn.recorder:finish_message(id, { role = "assistant", tool_calls = calls }, {
    model = result.model or body.model or turn.selection.model, duration_ms = result.duration_ms or body.duration_ms,
    usage = result.usage or body.usage, finish_reason = result.finish_reason,
    completion = measurement and { latest_response_usage = measurement, provider = turn.selection.provider },
    provider_context = result.provider_context or body.provider_context,
  })
  turn.message, turn.calls = nil, calls
  if calls then
    turn.phase = "calls"
  else
    turn.phase = "answer"
    turn.result = { constructor = "Ok", value = text }
  end
end

local function response(node, body, actor)
  local turn = node.turn
  if not turn or not turn.request or turn.request ~= body.request_id
      or body.provider ~= turn.selection.provider then return end
  local event = body.event
  if body.kind == provider.invoke_rejected.kind then
    turn.request = nil
    M.stop(node, "provider invocation rejected: " .. tostring(body.code))
  elseif event == "usage" or event == "completed" or event == "result" then
    if (not body.model or body.model == turn.selection.model) and usage.measurement(body.latest_response_usage) then
      turn.managed_usage = body.request_id
      turn.measurement = usage.measurement(body.latest_response_usage)
    elseif body.result and type(body.result) == "table" and usage.measurement(body.result.latest_response_usage) then
      turn.managed_usage = nil
    end
    if event ~= "usage" then
      turn.request = nil
      complete(node, body, actor, body.request_id)
    end
  elseif event == "failed" or event == "error" or event == "interrupted" then
    turn.request = nil
    provider_stop(node, body, event)
  else
    events.observe(turn, body)
  end
end

function M.receiver(publish, actor)
  local index = require("runtime.mag-result-index").new()
  local runs, conversations, sequence = {}, {}, 0

  if actor.listen_private then actor.listen_private(function(reply) index.observe(reply, runs) end) end

  local function receipt(event, rejection)
    local node = conversations[event.conversation_id]
    local turn = node and node.turn
    local kind = turn and turn.pending[event.event_id]
    if not kind or (not rejection and event.kind ~= kind) then return end
    turn.pending[event.event_id] = nil
    if rejection then
      local reason = "conversation fact rejected: " .. rejection
      if turn.firing_error then turn.firing_error = turn.firing_error .. "; " .. reason end
      M.stop(node, reason)
    elseif event.event_id == turn.input_end then
      turn.watermark = event.sequence
    end
    -- Also wait for earlier writes: a terminal receipt alone cannot turn
    -- a rejected message into a successful answer.
    if turn.awaiting_checkpoint or next(turn.pending) then return end
    if turn.phase == "closing" then
      node.turn = nil
      index.turn_ended(node.id)
      if turn.fire then actor.finished(node, turn.fire, turn.result, turn) end
    elseif turn.phase == "answer" then
      turn.phase = "closing"
      turn.recorder:complete_turn()
    elseif turn.phase == "calls" then
      local fire = turn.fire
      turn.phase, turn.fire = "feedback", nil
      actor.calls(fire, turn.calls, node, turn)
    elseif turn.phase == "siblings" then
      actor.after_siblings(node, turn)
    elseif turn.phase == "input" then
      if not turn.watermark then return M.stop(node, "missing input watermark") end
      preflight(node, turn)
    end
  end

  return function(body)
    if actor.calls then index.observe(body, runs) end
    if actor.compaction then actor.compaction.receive(body) end
    local nodes = runs[body.run_id]
    local node = nodes and nodes[body.node_id]
    if body.kind == actor.kind then
      if not node then
        nodes = nodes or {}
        runs[body.run_id] = nodes
        sequence = sequence + 1
        local prefix = actor.name .. ":" .. body.run_id .. ":" .. sequence
        local attempt_prefix = prefix
        -- Provider request ids key recorded facts, and a resumed process restarts
        -- both the run scope and this sequence, so the run id keeps them unique.
        -- The scope stays in front because consumers match it as a prefix.
        if actor.kind == "mag.model_turn" then
          attempt_prefix = body.context.scope .. "/" .. prefix
        end
        node = { results = index, id = prefix, prefix = attempt_prefix, visits = 0, run_id = body.run_id, node_id = body.node_id,
          attempt = 0, queue = {}, seen = {}, publish = publish, compaction = actor.compaction }
        nodes[body.node_id] = node
        conversations[node.id] = node
      end
      if node.seen[body.firing_id] then return end
      node.seen[body.firing_id] = true
      actor.fire(node, body, function(id)
        if conversations[id] and conversations[id] ~= node then return nil, "conversation already open" end
        conversations[node.id] = nil
        node.id, conversations[id] = id, node
        return true
      end)
    elseif node and body.kind == "graph.node.signal" and actor.signal then
      actor.signal(node, body)
    elseif node and body.kind == "graph.node.cancel" then
      if body.reason == "retired" then
        conversations[node.id] = nil
        nodes[body.node_id] = nil
        if not next(nodes) then runs[body.run_id] = nil end
      end
      actor.interrupt(node, body)
    elseif body.kind == conversation.fact_recorded.kind then
      receipt(body.event)
    elseif body.kind == conversation.fact_rejected.kind then
      receipt(body, body.code)
    elseif body.kind == provider.event.kind or body.kind == provider.invoke_rejected.kind then
      local owner = conversations[body.conversation_id]
      if owner then response(owner, body, actor) end
    end
  end
end

return M
