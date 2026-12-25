local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local published = {}
local MAX_INVALID_ANSWERS = 3
local function new_actor()
  local model_context = require("libs.model-context").new { result_bytes = 32 * 1024, round_bytes = 96 * 1024 }
  return require("nodes.model_turn").new(function(body) published[#published + 1] = body end, { echo = true },
    model_context, MAX_INVALID_ANSWERS)
end
local receive = new_actor()
local cases = {}

local function only(kind)
  local found
  for _, body in ipairs(published) do
    if body.kind == kind then
      assert(not found, "duplicate " .. kind)
      found = body
    end
  end
  return assert(found, "missing " .. kind)
end

local cursor, sequence = 0, 0
local function receipts(reject)
  while cursor < #published do
    cursor = cursor + 1
    local body = published[cursor]
    if body.kind == conversation.compaction_prepare_request.kind and body.policy.kind == "Disabled" then
      receive(conversation.compaction_prepared { request_id = body.request_id, provider = body.provider,
        outcome = { kind = "Ready", capability = { kind = "supported" } } })
    elseif body.kind == conversation.context_request.kind then
      assert(body.min_watermark <= sequence)
      receive(conversation.context_snapshot { request_id = body.request_id, conversation_id = body.conversation_id,
        found = true, context = { watermark = sequence, history_length = 1, policy_state = {} } })
    elseif body.kind == conversation.fact_append.kind then
      local fact = body.fact
      if fact.kind == reject then
        receive(conversation.fact_rejected { conversation_id = fact.conversation_id,
          event_id = fact.event_id, code = "invalid_message" })
        reject = nil
      else
        sequence = sequence + 1
        receive(conversation.fact_recorded { event = { conversation_id = fact.conversation_id,
          event_id = fact.event_id, kind = fact.kind, sequence = sequence } })
      end
    end
  end
  assert(not reject, "no fact to reject")
end

local absent = { present = false, value = "" }
local function prompt(id, occurrence, control, thresholds)
  local input = control or { constructor = "Left", value = id }
  if occurrence then
    input = { constructor = "Begin", value = { occurrence = occurrence, turn_id = id,
      selection = { provider = "mock", model = "test", reasoning_effort = absent, provider_options = {} },
      messages = { { content = id, submission_ids = { id }, delivery_id = absent,
        input_cause = absent, authored_prompt = absent } } } }
  end
  receive { kind = "mag.model_turn", run_id = "run", node_id = "model", firing_id = id,
    context = { conversation_id = "root", scope = "run-scope" }, input = input,
    params = { system = "", tools = thresholds and { "echo" } or {}, tool_approval_policy = { constructor = "Default" },
      live_report = occurrence ~= nil, cancelled = true, provider = "mock", model = "test", model_profile = absent,
      reasoning_effort = absent, provider_options = {}, compaction_policy = thresholds or { constructor = "Disabled" } } }
end

-- The one value that the node gave: a report of `occurrence` that says `name`, or what is
-- on the wire of that name.
local function terminal(id, occurrence, name)
  local done = only("graph.node.done")
  assert(done.firing_id == id and #done.outputs == 1)
  local output = done.outputs[1]
  if not occurrence then
    assert(output.wire == "nefor.llm." .. name, output.wire)
    return output.value
  end
  assert(output.wire == "nefor.llm.Report" and output.value[1] == occurrence)
  local report = output.value[2]
  assert(report.constructor == name, report.constructor)
  return report.value
end

local function gave_nothing(id)
  local done = only("graph.node.done")
  assert(done.firing_id == id and #done.outputs == 0)
end

local function observe(request, event)
  event.conversation_id, event.provider = request.conversation_id, request.provider
  event.request_id = request.request_id
  receive(provider.event(event))
end

local function start()
  prompt("first")
  receipts()
  return only(provider.invoke_requested.kind)
end

local function complete(request, result)
  receive(provider.event { conversation_id = request.conversation_id, provider = request.provider,
    request_id = request.request_id, event = "completed", result = result or { text = "answer" } })
end

local function failed(id)
  local result = terminal(id, nil, "Finished")
  assert(result.constructor == "Error" and result.value.reason.constructor == "ProviderError")
end

function cases.reject_input()
  prompt("first")
  receipts("message_completed")
  failed("first")
  for _, body in ipairs(published) do assert(body.kind ~= provider.invoke_requested.kind) end
end

function cases.reject_invoke()
  local request = start()
  receive(provider.invoke_rejected { conversation_id = request.conversation_id,
    provider = request.provider, request_id = request.request_id, code = "stale_watermark" })
  receipts()
  failed("first")
  local count = #published
  complete(request)
  assert(#published == count)
end

function cases.late_completion()
  local request = start()
  complete(request)
  local count = #published
  complete(request)
  assert(#published == count)
  receipts()
  assert(terminal("first", nil, "Finished").constructor == "Ok")
  count = #published
  complete(request)
  assert(#published == count)
end

local function cancel(request, reason)
  receive { kind = "graph.node.cancel", run_id = "run", node_id = "model", reason = reason }
  local sent = only(provider.cancel_requested.kind)
  assert(sent.request_id == request.request_id and sent.conversation_id == request.conversation_id)
end

function cases.interrupt()
  local request = start()
  cancel(request, "interrupt")
  local count = #published
  complete(request)
  assert(#published == count)
  receipts()
  assert(terminal("first", nil, "Cancelled").reason == "interrupt")
end

function cases.retire()
  local old = start()
  cancel(old, "retired")
  receipts()
  for _, body in ipairs(published) do assert(body.kind ~= "graph.node.done") end
  published, cursor = {}, 0
  local fresh = start()
  assert(fresh.request_id ~= old.request_id)
  local count = #published
  complete(old)
  assert(#published == count)
  complete(fresh)
  receipts()
  assert(terminal("first", nil, "Finished").constructor == "Ok")
end

local function steer()
  receive { kind = "graph.node.signal", run_id = "run", node_id = "model",
    name = "steer", message = { text = "only for the current turn" } }
end

function cases.final_steer()
  for _, ending in ipairs({ "answer", "error" }) do
    local request = start()
    steer()
    complete(request, ending == "error" and { finish_reason = "error", error = "failed" } or nil)
    steer()
    receipts()
    assert(terminal("first", nil, "Finished").constructor == (ending == "error" and "Error" or "Ok"))
    published, cursor = {}, 0
    steer()
    prompt("next")
    receipts()
    local next_request = only(provider.invoke_requested.kind)
    assert(next_request.conversation_id == request.conversation_id)
    local messages = 0
    for _, body in ipairs(published) do
      if body.fact and body.fact.kind == "message_completed" then messages = messages + 1 end
    end
    assert(messages == 1, "steer escaped into the next prompt")
    receive { kind = "graph.node.cancel", run_id = "run", node_id = "model", reason = "retired" }
    receipts()
    published, cursor = {}, 0
  end
end

function cases.bad_feedback()
  local thresholds = { constructor = "Thresholds", value = { soft_percent = 60, step_percent = 10, hard_percent = 90 } }
  for _, mixed in ipairs({ false, true }) do
    receive = new_actor()
    published, cursor = {}, 0
    prompt("A", 41, nil, thresholds)
    receipts()
    local prepare = only(conversation.compaction_prepare_request.kind)
    receive(conversation.compaction_prepared { request_id = prepare.request_id, provider = prepare.provider,
      outcome = { kind = "Ready", regular_window = 10000 } })
    local read = only(conversation.context_request.kind)
    receive(conversation.context_snapshot { request_id = read.request_id, conversation_id = read.conversation_id,
      found = true, context = { watermark = read.min_watermark, history_length = 1, policy_state = {} } })
    local calls = { { id = "self", name = "self_compact", args = {} } }
    if mixed then calls[2] = { id = "external", name = "echo", args = {} } end
    complete(only(provider.invoke_requested.kind), { finish_reason = "tool_calls", tool_calls = calls })
    receipts()
    local siblings = terminal("A", nil, "ToolCalls").calls
    assert(#siblings == (mixed and 1 or 0))
    published, cursor = {}, 0
    prompt("B", 42, nil, thresholds)
    prompt("C", 43, nil, thresholds)
    local null = nefor.json.decode("null")
    local wrong = nefor.json.mark_array({ { id = "wrong", name = "echo",
      origin = {constructor="Standalone", value=null}, settlement = {constructor="Unanswered", value="rejected"} } })
    prompt("feedback", nil, { constructor = "Right", value = { feedback = { executor="tools", firing_id="bad", results = wrong }, following = {} } })
    assert(table.remove(published, 1).diagnostic.kind == "unused_tool_results")
    assert(#published == 1 and published[1].fact.kind == "turn_failed")
    receipts(mixed and "turn_failed" or nil)
    receive { kind = "graph.node.cancel", run_id = "run", node_id = "model", reason = "retired" }
    receipts()
    local done = only("graph.node.done")
    assert(#published == 2 and done.firing_id == "feedback" and not done.outputs)
    assert(done.error:find(mixed and "does not match" or "more results", 1, true))
    if mixed then assert(done.error:find("conversation fact rejected: invalid_message", 1, true)) end
  end
end

function cases.failure()
  for _, nested in ipairs({ false, true }) do
    receive = new_actor()
    prompt("A")
    receipts()
    local request = only(provider.invoke_requested.kind)
    published, cursor = {}, 0
    local effects = nested and "none" or "unknown"
    local failure = { error = { code = "delivery", message = "lost" }, effects = effects, duration_ms = 31,
      text = "partial", provider_context = { history = "private" } }
    if nested then
      failure.finish_reason = "error"
      complete(request, failure)
    else
      failure.event = "error"
      observe(request, failure)
    end
    local fact = only(conversation.fact_append.kind).fact
    assert(fact.kind == "turn_failed" and fact.detail.effects == effects)
    assert(fact.detail.error.code == "delivery" and fact.detail.duration_ms == 31)
    assert(fact.detail.text == nil and fact.detail.provider_context == nil and fact.detail.result == nil)
    receipts()
    local result = terminal("A", nil, "Finished")
    assert(result.constructor == "Error" and result.value.reason.value.message == "lost")
    published, cursor = {}, 0
  end
end

function cases.interruption()
  for _, live in ipairs({ false, true }) do
    receive = new_actor()
    local a, b
    if live then a, b = 41, 42 end
    local ending = live and "Settled" or "Finished"
    prompt("A", a)
    receipts()
    local first = only(provider.invoke_requested.kind)
    published, cursor = {}, 0
    prompt("B", b)
    assert(#published == 0)
    if live then observe(first, { event = "interrupted", message = "lost" })
    else complete(first, { finish_reason = "interrupted", error = "lost" }) end
    for _, body in ipairs(published) do
      assert(body.kind ~= provider.invoke_requested.kind and body.kind ~= "graph.node.done")
    end
    receipts()
    local failure = terminal("A", a, ending)
    assert(failure.constructor == "Error" and failure.value.reason.constructor == "ProviderError")
    local second = only(provider.invoke_requested.kind)
    assert(second.request_id ~= first.request_id and second.conversation_id == first.conversation_id)
    published, cursor = {}, 0
    complete(first)
    assert(#published == 0)
    complete(second)
    receipts()
    assert(terminal("B", b, ending).constructor == "Ok")
    published, cursor = {}, 0
  end
end

function cases.cancel()
  receive = new_actor()
  prompt("A", 17)
  receipts()
  cancel(only(provider.invoke_requested.kind), "interrupt")
  receipts()
  assert(terminal("A", 17, "Cancelled").reason == "interrupt")
end

function cases.cancel_mixed_batch()
  receive = new_actor()
  local released
  local inbox = require("nodes.nudges").new(function(done)
    released = done.outputs[1]
  end)
  local function put(tag, value)
    inbox { kind = "graph.node.nudges", run_id = "run", node_id = "inbox", firing_id = tag,
      params = {}, input = { constructor = tag, value = value } }
  end
  put("Prompt", "hello")
  prompt("first", nil, { constructor = "Left", value = released.value }, { constructor = "Disabled" })
  receipts()
  local request = only(provider.invoke_requested.kind)
  complete(request, { finish_reason = "tool_calls", tool_calls = {
    { id = "A", name = "echo", arguments = {} }, { id = "B", name = "echo", arguments = {} },
  } })
  receipts()
  local calls = terminal("first", nil, "ToolCalls").calls
  local exchanges = {}
  for _, body in ipairs(published) do
    local fact = body.fact
    if fact and fact.kind == "tool_call_completed" then exchanges[fact.call.tool_call_id] = fact.exchange_id end
  end
  published, cursor = {}, 0
  for i, call in ipairs(calls) do
    receive { kind = "gate.tool.invoke", id = call.id, name = call.name, invocation = {
      capability_id = call.id, run_id = "run", actor_id = "tools", model_actor_id = "model",
      conversation_id = request.conversation_id, tool_slot = { firing_id = "batch", index = i } } }
  end
  receive { kind = "tool.result", id = "A", output = "completed A" }
  receive { kind = "graph.node.cancel", run_id = "run", node_id = "model", reason = "interrupt" }
  local origin = { constructor = "Conversation", value = request.conversation_id }
  put("Results", { executor = "tools", firing_id = "batch", results = {
    { id = "A", name = "echo", origin = origin, settlement = { constructor = "Returned", value = "A" } },
    { id = "B", name = "echo", origin = origin, settlement = { constructor = "Interrupted", value = "interrupt" } },
  } })
  assert(released.wire == "nefor.nudges.Resume")
  prompt("feedback", nil, { constructor = "Right", value = released.value }, { constructor = "Disabled" })
  receipts()
  local settled = {}
  for _, body in ipairs(published) do
    assert(body.kind ~= provider.invoke_requested.kind)
    local fact = body.fact
    if fact and (fact.kind == "tool_result_recorded" or fact.kind == "tool_error_recorded") then
      settled[#settled + 1] = fact
    end
  end
  assert(#settled == 2)
  assert(settled[1].exchange_id == exchanges.A and settled[1].result == "completed A")
  assert(settled[2].exchange_id == exchanges.B and settled[2].error == "interrupt")
  assert(terminal("feedback", nil, "Cancelled").reason == "interrupt")
end

function cases.stop_queued()
  receive = new_actor()
  prompt("A", 21)
  receipts()
  local first = only(provider.invoke_requested.kind)
  assert(first.invocation.run_id == "run" and first.invocation.actor_id == "model")
  assert(first.invocation.turn_id == "A" and first.invocation.capability_id == first.request_id)
  assert(first.invocation.run_scope == "run-scope" and first.invocation.conversation_id == first.conversation_id)
  published, cursor = {}, 0
  prompt("B", 22)
  prompt("stop", nil, { constructor = "StopTurn", value = { turn_id = "B", reason = "skip" } })
  gave_nothing("stop")
  assert(#published == 1)
  published, cursor = {}, 0
  complete(first)
  receipts()
  local results = {}
  for _, body in ipairs(published) do
    assert(body.kind ~= provider.invoke_requested.kind and body.kind ~= provider.cancel_requested.kind)
    if body.kind == "graph.node.done" then results[#results + 1] = body end
  end
  assert(#results == 2)
  published = { results[1] }
  assert(terminal("A", 21, "Settled").constructor == "Ok")
  published = { results[2] }
  assert(terminal("B", 22, "Cancelled").reason == "skip")
end

function cases.queued_begin_options()
  receive = new_actor()
  prompt("A", 31)
  receipts()
  local first = only(provider.invoke_requested.kind)
  published, cursor = {}, 0
  prompt("B", 32)
  local next = { provider = "mock", model = "next", reasoning_effort = absent, provider_options = {} }
  prompt("options", nil, { constructor = "Options", value = next })
  gave_nothing("options")
  published, cursor = {}, 0
  complete(first)
  receipts()
  local second = only(provider.invoke_requested.kind)
  assert(second.model == "next", "queued Begin kept the model from before Options")
end

function cases.options()
  receive = new_actor()
  prompt("invalid", nil, { constructor = "Options", value = {
    provider = "mock", model = "", reasoning_effort = absent, provider_options = {} } })
  local failure = terminal("invalid", nil, "Finished")
  assert(failure.constructor == "Error" and failure.value.reason.value.message == "model must be a non-empty string")
  assert(#published == 1)
end

function cases.stream()
  receive = new_actor()
  local ids = {}
  for i, text in ipairs({ "answer", "preview continued", "preview" }) do
    published, cursor = {}, 0
    prompt(text, i)
    receipts()
    local request = only(provider.invoke_requested.kind)
    assert(request.request_id:find("run-scope/", 1, true) == 1 and not ids[request.request_id])
    ids[request.request_id] = true
    local first = #published + 1
    observe(request, { event = "text_delta", text = "preview" })
    complete(request, { text = text })
    receipts()
    local answer = terminal(text, i, "Settled")
    assert(answer.constructor == "Ok" and answer.value == text)
    local chunks, completed = {}, 0
    for j = first, #published do
      local fact = published[j].fact
      if fact and fact.kind == "content_chunk_appended" then
        chunks[#chunks + 1] = fact.chunk.data
      elseif fact and fact.kind == "message_completed" then
        completed = completed + 1
      end
    end
    assert(completed == 1 and table.concat(chunks) == (i == 2 and text or "preview"))
  end
end

-- The provider counts the tokens before its last event, and only there.
function cases.usage()
  receive = new_actor()
  prompt("A")
  receipts()
  local request = only(provider.invoke_requested.kind)
  observe(request, { event = "usage", usage = { prompt_tokens = 20, completion_tokens = 5 } })
  complete(request, { text = "answer", finish_reason = "stop", duration_ms = 100 })
  receipts()
  for _, body in ipairs(published) do
    local fact = body.fact
    if fact and fact.kind == "message_completed" and fact.finish_reason == "stop" then
      assert(fact.duration_ms == 100 and fact.usage.completion_tokens == 5)
      return
    end
  end
  error("no answer was recorded")
end

function cases.unreadable_calls()
  receive = new_actor()
  local disabled = { constructor = "Disabled" }
  local conversation_id
  local function answer(arguments)
    local request = only(provider.invoke_requested.kind)
    conversation_id = request.conversation_id
    published, cursor = {}, 0
    complete(request, { finish_reason = "tool_calls",
      tool_calls = { { id = "call", name = "echo", arguments = arguments } } })
    receipts()
  end
  prompt("A", nil, nil, disabled)
  receipts()
  for _ = 1, MAX_INVALID_ANSWERS - 1 do answer('{"text": ') end
  -- One that can be read starts the count again.
  answer("{}")
  assert(#terminal("A", nil, "ToolCalls").calls == 1)
  published, cursor = {}, 0
  prompt("B", nil, { constructor = "Right", value = { following = {}, feedback = { executor = "tools", firing_id = "batch",
    results = { { id = "call", name = "echo", origin = { constructor = "Conversation", value = conversation_id },
      settlement = { constructor = "Unanswered", value = "nobody was there" } } } } } }, disabled)
  receipts()
  for _ = 1, MAX_INVALID_ANSWERS do answer('{"text": ') end
  local result = terminal("B", nil, "Finished")
  assert(result.constructor == "Error")
  local message = result.value.reason.value.message
  assert(message:find(MAX_INVALID_ANSWERS .. " times in a row", 1, true) and message:find("invalid JSON arguments for echo", 1, true), message)
  for _, body in ipairs(published) do assert(body.kind ~= provider.invoke_requested.kind) end
end

function cases.retry()
  receive = new_actor()
  prompt("A")
  receipts()
  local request = only(provider.invoke_requested.kind)
  observe(request, { event = "text_delta", text = "provisional" })
  observe(request, { event = "tool_call", name = "echo" })
  observe(request, { event = "retry", message = "connection reset" })
  observe(request, { event = "text_delta", text = "replacement" })
  local result = { text = "replacement", finish_reason = "stop", usage = { total_tokens = 23 } }
  complete(request, result)
  complete(request, result)
  receipts()
  local answer = terminal("A", nil, "Finished")
  assert(answer.constructor == "Ok" and answer.value == "replacement")
  only(provider.invoke_requested.kind)
  local discarded, retries, usage = 0, 0, 0
  for _, body in ipairs(published) do
    local fact = body.fact
    if fact and fact.kind == "message_interrupted" and fact.visibility == "discarded" then
      discarded = discarded + 1
    elseif fact and fact.kind == "retry_started" then
      retries = retries + 1
    elseif fact and fact.kind == "response_usage_recorded" then
      assert(fact.request_id == request.request_id and fact.latest_response_usage.total_tokens == 23)
      usage = usage + 1
    end
  end
  assert(discarded == 1 and retries == 1 and usage == 1)
end

return cases
