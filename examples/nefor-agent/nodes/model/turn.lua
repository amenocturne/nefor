-- One turn of a model: it is asked something, answers, and may go through any
-- number of tool calls before its final answer.
--
-- Everything is written to the conversation, which conversation-manager keeps
-- (lua/libs/conversation-manager), and the provider answers from there. A fact is
-- in the conversation when the manager says so with a receipt; only then may
-- something be done that relies on it. So a turn goes from phase to phase as its
-- receipts come in:
--
--   input ─> preflight ─> provider ─┬─> calls ─> feedback ─> input …
--                                   └─> answer ─> closing
--
--   input      the prompt, or what the tools returned, is being written
--   preflight  is there room for it? (compaction.lua)
--   provider   the provider answers (stream.lua)
--   calls      the tool calls it wants are being written
--   feedback   the graph runs the tools
--   answer     the final answer is being written
--   closing    the end of the turn is being written, however it ended
--
-- Three more belong to compaction: `delivery` waits until a notice counts as read,
-- `siblings` until the results of the other calls of a round are written, and
-- `self` while the model compacts its own conversation.
--
-- Two nodes use this file: model_turn.lua and model_prompt.lua. Each is a table:
--
--   name, kinds                as for every node (node.lua)
--   fire(node, firing)         start a turn or go on with one
--   cancel(node, reason)       the run is interrupted, or the node gone
--   read_calls(turn, result)   the tool calls of an answer; an error; and whether
--                              the model can correct it
--   finished(node, turn)       the turn is over, and turn.result says how
--   calls(node, turn), correct(node, turn, err), after_siblings(node, turn),
--   signal, compaction         only model_turn.lua has these
local conversation = require("nefor.conversation_protocol")
local facts = require("libs.conversation-facts")
local image = require("nefor.image_media")
local nodes = require("nodes.node")
local provider = require("nefor.provider_protocol")
local stream = require("nodes.model.stream")
local tool_replies = require("nodes.model.tool_replies")
local usage = require("nefor.context_usage")
local uuid = require("core.envelope").uuid_lite

local M = {}

-- What a model node answers when there is no answer from the model.
function M.failure(message)
  return { constructor = "Error", value = {
    last_output = nefor.json.decode("null"),
    reason = { constructor = "ProviderError", value = {
      message = message, detail = { present = false, value = "" },
    } },
  } }
end

-- MAG's OptionalIdentifier.
function M.optional(field)
  if field.present then return field.value end
end

-- === Asking ===

-- Start a turn with `opening`: { turn_id, policy, offer, compaction_policy, system,
-- occurrence }. The first one also starts the conversation, unless it is the
-- session's own.
function M.open(node, firing, selection, opening)
  node.turns = node.turns + 1
  local turn = {
    turn_id = opening.turn_id or ("turn:" .. node.turns),
    occurrence = opening.occurrence,  -- which of the lead's turns it is, for its report
    policy = opening.policy,          -- the approval policy of its tool calls
    offer = opening.offer,            -- the tools it may call (tools.lua)
    compaction_policy = opening.compaction_policy,

    phase = nil,
    firing = nil,       -- the firing that waits for an answer
    selection = nil,    -- the provider and model of the request
    pending = {},       -- the facts without a receipt
    last_input = nil,   -- the last fact the request must see …
    watermark = nil,    -- … and its place in the conversation
    request = nil,      -- what the provider works on
    calls = nil,        -- the calls of the last answer, until their results come
    measurement = nil,  -- how full the context was, as the provider counted
    result = nil,       -- how the turn ended
    firing_error = nil, -- set when that fails the run, not just the turn
    -- Whoever needs more keeps it here too: stream.lua what was streamed, compaction.lua
    -- the notice of the request, model_turn.lua what was said and stopped meanwhile.
  }
  node.turn = turn
  local provenance = { run_id = firing.run_id, actor_id = firing.node_id,
    provider = selection.provider, model = selection.model, reasoning_effort = M.optional(selection.reasoning_effort),
    provider_options = selection.provider_options }
  turn.recorder = facts.new {
    conversation_id = node.id, turn_id = turn.turn_id, provenance = provenance,
    emit = function(fact)
      turn.pending[fact.event_id] = true
      if fact.kind == "message_completed" or fact.kind == "generation_pair_selected" then
        turn.last_input = fact.event_id
      end
      -- An image a tool returned is stored once, under this id.
      local result = fact.kind == "tool_result_recorded" and fact.result
      local new_image = result and image.is_image_media(result) and not result.occurrence
      node.publish(conversation.fact_append { fact = fact, image_append_id = new_image and uuid() or nil })
    end,
  }
  if node.turns == 1 then
    if not node.is_session then turn.recorder:create(provenance) end
    if opening.system and opening.system ~= "" then turn.recorder:seed_message { role = "system", content = opening.system } end
  end
  turn.recorder:start_turn()
end

-- Write messages to the conversation and, once they are in it, ask the provider.
function M.ask(node, firing, selection, messages)
  local turn = node.turn
  local before = turn.selection
  turn.phase, turn.firing, turn.selection = "input", firing, selection
  turn.watermark, turn.calls = nil, nil
  -- After a compaction there may be nothing new to say. Then what the compaction
  -- wrote is the last input.
  if #messages > 0 then turn.last_input = nil end
  stream.reset(turn)
  for _, message in ipairs(messages) do
    turn.recorder:message(message, nil, message.role == "tool" and "continuation" or nil)
  end
  -- The person switched models since the last request. It goes after the results of
  -- that request, which belong to the model before.
  if before and (before.provider ~= selection.provider or before.model ~= selection.model) then
    turn.recorder:select_generation_pair(selection.provider, selection.model)
  end
end

local function send_request(node, id)
  local turn, context = node.turn, node.turn.firing.context
  local selection, offer = turn.selection, turn.offer or {}
  turn.phase, turn.request = "provider", id
  node.publish(provider.invoke_requested {
    request_id = id, conversation_id = node.id, context_watermark = turn.watermark,
    provider = selection.provider, model = selection.model,
    reasoning_effort = M.optional(selection.reasoning_effort), provider_options = selection.provider_options,
    tools = offer.names, tool_specs = offer.specs, approval_policy = turn.policy,
    notice_id = turn.notice_id, epoch_id = turn.epoch_id, -- set by compaction.lua
    invocation = {
      session_id = context.session_id, run_id = node.run_id, run_scope = context.scope,
      actor_id = node.node_id, model_actor_id = node.node_id, capability_id = id,
      principal = context.principal, conversation_id = node.id, root_conversation_id = context.conversation_id,
      turn_id = turn.turn_id, provider = selection.provider, model = selection.model,
    },
  })
end

local function prepare_request(node)
  local turn = node.turn
  node.requests = node.requests + 1
  local id = node.prefix .. ":attempt:" .. node.requests
  turn.phase, turn.measurement = "preflight", nil
  if not node.compaction then return send_request(node, id) end
  node.compaction.before(node, turn, function() send_request(node, id) end, function(reason)
    -- Not being able to ask at all fails the run; a failed answer is the turn's.
    if turn.phase == "preflight" then turn.firing_error = reason end
    M.stop(node, reason)
  end)
end

-- === Ending without an answer ===

-- Stop the turn. `detail` is what the provider said of a failure.
function M.stop(node, reason, interrupted, detail)
  local turn = node.turn
  turn.result = M.failure(reason)
  turn.interruption = interrupted and reason or nil
  if turn.phase == "closing" then return end
  turn.phase = "closing"
  local function close()
    turn.compaction_ends = nil
    if turn.request then
      node.publish(provider.cancel_requested { conversation_id = node.id, request_id = turn.request,
        provider = turn.selection.provider })
      turn.request = nil
    end
    stream.close(turn, reason)
    detail = detail or {}
    detail.reason = reason
    detail.error = detail.error or turn.firing_error
    if turn.measurement then
      detail.completion = { latest_response_usage = turn.measurement, provider = turn.selection.provider }
    end
    if turn.message then turn.recorder:interrupt_message(turn.message, detail) end
    -- Every call must have a result before the conversation can go on.
    for _, call in ipairs(turn.calls or {}) do
      turn.recorder:message({ role = "tool", tool_call_id = call.id, name = call.name,
        error = "Tool result unavailable: " .. reason }, nil, "continuation")
    end
    turn.calls = nil
    if interrupted then turn.recorder:interrupt_turn(detail) else turn.recorder:fail_turn(detail) end
  end
  if not node.compaction then return close() end
  turn.compaction_ends = true -- its last facts come before the end of the turn
  node.compaction.cancel(node, close)
end

-- Stop the turn because somebody wants that, unless it is ending already.
function M.interrupt(node, reason)
  if node.turn and node.turn.phase ~= "closing" then M.stop(node, reason, true) end
end

-- What is recorded of a failure. Never the answer or what the provider keeps for
-- itself, which can be in the same message.
local FAILURE_FIELDS = { "error", "message", "code", "effects", "duration_ms" }

local function provider_failed(node, body, ending)
  local detail = {}
  for _, source in ipairs({ body, body.result or {} }) do
    for _, field in ipairs(FAILURE_FIELDS) do
      if source[field] ~= nil then detail[field] = source[field] end
    end
  end
  local err = detail.error
  if type(err) == "table" then err = err.message or err.code end
  local interrupted = ending == "interrupted"
  node.turn.provider_interrupted = interrupted
  M.stop(node, tostring(detail.message or err or ending), interrupted, detail)
end

-- === The answer ===

local function complete(node, spec, body, measurement)
  local turn, result = node.turn, body.result or body
  stream.close(turn, "provider completion ended before native tool execution completed")
  local calls, err, correctable = spec.read_calls(turn, result)
  if correctable then return spec.correct(node, turn, err) end
  if err then return M.stop(node, err) end
  -- The person has read the streamed text, so it stays. The final text can go on
  -- from there, or differ from it; then only the graph gets the final one.
  local streamed = table.concat(turn.text)
  local text = result.text
  if text == nil or text == "" then text = streamed end
  local message = stream.message(turn)
  if #text > #streamed and text:sub(1, #streamed) == streamed then
    turn.recorder:content(message, "text", text:sub(#streamed + 1))
  end
  turn.recorder:finish_message(message, { role = "assistant", tool_calls = calls }, {
    model = result.model or body.model or turn.selection.model, duration_ms = result.duration_ms or body.duration_ms,
    usage = result.usage or body.usage, finish_reason = result.finish_reason,
    completion = measurement and { latest_response_usage = measurement, provider = turn.selection.provider },
    provider_context = result.provider_context or body.provider_context,
  })
  turn.message, turn.calls = nil, calls
  turn.phase = calls and "calls" or "answer"
  if not calls then turn.result = { constructor = "Ok", value = text } end
end

local function provider_completed(node, spec, body)
  local turn, result = node.turn, body.result or body
  turn.request = nil
  if result.finish_reason == "error" or result.finish_reason == "interrupted" then
    return provider_failed(node, body, result.finish_reason)
  end
  if not node.compaction then return complete(node, spec, body) end
  turn.phase = "delivery"
  node.compaction.success(node, body, function(measurement) complete(node, spec, body, measurement) end)
end

local FAILURES = { failed = true, error = true, interrupted = true }

-- A message of the provider about the request it works on.
local function provider_event(node, spec, body)
  local turn, event = node.turn, body.event
  if event == "usage" or event == "completed" or event == "result" then
    turn.measurement = usage.measurement(body.latest_response_usage) or turn.measurement
  end
  if event == "completed" or event == "result" then
    provider_completed(node, spec, body)
  elseif FAILURES[event] then
    turn.request = nil
    provider_failed(node, body, event)
  else
    stream.observe(turn, body)
  end
end

-- === Receipts ===

-- What follows when everything a phase has written is in the conversation.
local after = {}

function after.input(node) prepare_request(node) end

function after.calls(node, spec)
  node.turn.phase = "feedback"
  spec.calls(node, node.turn)
end

function after.siblings(node, spec) spec.after_siblings(node, node.turn) end

function after.answer(node)
  node.turn.phase = "closing"
  node.turn.recorder:complete_turn()
end

function after.closing(node, spec)
  local turn = node.turn
  node.turn = nil
  node.replies.turn_ended(node.id)
  spec.finished(node, turn)
end

local function receipt(node, spec, fact, rejection)
  local turn = node.turn
  if not turn or not turn.pending[fact.event_id] then return end
  turn.pending[fact.event_id] = nil
  if rejection then
    local reason = "conversation fact rejected: " .. rejection
    if turn.firing_error then turn.firing_error = turn.firing_error .. "; " .. reason end
    M.stop(node, reason)
  elseif fact.event_id == turn.last_input then
    turn.watermark = fact.sequence
  end
  if next(turn.pending) or turn.compaction_ends then return end
  if after[turn.phase] then after[turn.phase](node, spec) end
end

-- === The nodes ===

-- What a module does with messages. `spec` is described at the top.
function M.receiver(publish, spec)
  local replies = tool_replies.new()
  local conversations = {} -- the nodes, by the conversation they write
  local count = 0

  local on_node = nodes.receiver(spec.kinds, {
    open = function(firing)
      count = count + 1
      local name = spec.name .. ":" .. firing.run_id .. ":" .. count
      local node = {
        run_id = firing.run_id, node_id = firing.node_id, publish = publish, replies = replies,
        compaction = spec.compaction,
        id = name,          -- of its conversation
        is_session = false, -- the conversation is the session's own, the lead's
        -- Of its requests. A resumed session counts its nodes from one again, so the
        -- run is in it; the tool gate and the inspector expect the scope first.
        prefix = firing.context.scope .. "/" .. name,
        turns = 0, requests = 0,
        turn = nil,         -- the one that is open
        queue = {},         -- the prompts that wait for it to end
      }
      conversations[name] = node
      -- Write to this conversation instead, unless another node does.
      function node.bind(id)
        if conversations[id] and conversations[id] ~= node then return nil, "conversation already open" end
        conversations[node.id] = nil
        node.id, conversations[id] = id, node
        return true
      end
      return node
    end,
    fire = spec.fire,
    cancel = function(node, reason)
      if reason == "retired" then conversations[node.id] = nil end
      spec.cancel(node, reason)
    end,
    signal = spec.signal,
  })

  return function(body)
    replies.observe(body, conversations)
    if spec.compaction then spec.compaction.receive(body) end
    if body.kind == conversation.fact_recorded.kind then
      local node = conversations[body.event.conversation_id]
      if node then receipt(node, spec, body.event) end
    elseif body.kind == conversation.fact_rejected.kind then
      local node = conversations[body.conversation_id]
      if node then receipt(node, spec, body, body.code) end
    elseif body.kind == provider.event.kind or body.kind == provider.invoke_rejected.kind then
      local node = conversations[body.conversation_id]
      -- A request that was cancelled or has ended can still say something.
      if not node or not node.turn or not node.turn.request or node.turn.request ~= body.request_id then return end
      if body.kind == provider.event.kind then return provider_event(node, spec, body) end
      node.turn.request = nil
      M.stop(node, "provider invocation rejected: " .. body.code)
    else
      on_node(body)
    end
  end
end

return M
