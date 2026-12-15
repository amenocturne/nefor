local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local round = require("runtime.mag-provider-round")
local catalog = { echo = { owner = "fixture", name = "echo", description = "Echo",
  parameters = { type = "object" } } }
local published = {}
local receive = round(function(node, specs)
  return node.new(function(body) published[#published + 1] = body end, specs)
end, catalog)
local cases = {}

local function fire(id, constructor, value)
  receive { kind = "mag.provider_round", run_id = "run", node_id = "model", firing_id = id,
    params = { system = "", tools = { "echo" }, tool_approval_policy = { constructor = "Default" },
      selection = { provider = "mock", model = "test", provider_options = {},
        reasoning_effort = { present = false, value = "" } } },
    input = { constructor = constructor, value = value } }
end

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
    if body.kind == conversation.fact_append.kind then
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

local function start()
  fire("first", "Prompt", "hello")
  receipts()
  return only(provider.invoke_requested.kind)
end

local function complete(request, result)
  receive(provider.event { conversation_id = request.conversation_id, provider = request.provider,
    request_id = request.request_id, event = "completed", result = result or { text = "answer" } })
end

local function output(id, constructor)
  local done = only("graph.node.done")
  assert(done.run_id == "run" and done.node_id == "model" and done.firing_id == id)
  assert(done.output.wire == "round.Output" and done.output.value.constructor == constructor)
  return done.output.value.value
end

local function failed(id)
  local result = output(id, "Finished")
  assert(result.constructor == "Error" and result.value.reason.constructor == "ProviderError")
end

function cases.reject_input()
  fire("first", "Prompt", "hello")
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

function cases.bad_feedback()
  local request = start()
  complete(request, { finish_reason = "tool_calls", tool_calls = {
    { id = "call", name = "echo", arguments = {} },
  } })
  receipts()
  output("first", "ToolCalls")
  published, cursor = {}, 0
  fire("second", "Feedback", { content = false })
  receipts()
  failed("second")
  for _, body in ipairs(published) do
    assert(body.kind ~= provider.invoke_requested.kind)
    if body.fact then assert(body.fact.kind ~= "tool_result_recorded") end
  end
end

function cases.duplicate()
  local request = start()
  local count = #published
  fire("first", "Prompt", "hello")
  assert(#published == count)
  complete(request)
  count = #published
  complete(request)
  assert(#published == count)
  receipts()
  assert(output("first", "Finished").constructor == "Ok")
  count = #published
  fire("first", "Prompt", "hello")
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
  failed("first")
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
  assert(output("first", "Finished").constructor == "Ok")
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
    assert(output("first", "Finished").constructor == (ending == "error" and "Error" or "Ok"))
    published, cursor = {}, 0
    steer()
    fire("next", "Prompt", "new prompt")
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

return cases
