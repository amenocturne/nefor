-- Run with the stock turn harness's Lua paths and nefor.json installed.
local conversation = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local stock = require("runtime.mag-stock-compaction")
local measured = { kind = "completed_response", total_tokens = 20 }

local function start()
  local trace = { writes = {}, messages = {} }
  local recorder = {}
  function recorder:response_usage(id, p, m, value)
    assert(id == "request" and p == "p" and m == "a")
    table.insert(trace.writes, value)
  end
  function recorder:message(message) table.insert(trace.messages, message) end
  local turn = { turn_id = "turn", watermark = 1, recorder = recorder,
    selection = { provider = "p", model = "a" },
    compaction_policy = { kind = "Thresholds", soft_percent = 50, step_percent = 10, hard_percent = 90 } }
  local node = { id = "chat", turn = turn }
  local actor = stock.new(function(body) trace.last = body end)
  actor.before(node, turn, function() turn.request = "request" end, error)
  actor.receive { kind = conversation.compaction_prepared.kind, request_id = trace.last.request_id,
    provider = "p", outcome = { kind = "Ready", regular_window = 100, capability = { kind = "supported" } } }
  local function snapshot()
    assert(trace.last.kind == conversation.context_request.kind)
    actor.receive { kind = conversation.context_snapshot.kind, request_id = trace.last.request_id,
      conversation_id = node.id, found = true, context = { watermark = 2, history_length = 1, history_id = { 1 },
        policy_state = { epoch_id = "epoch", delivered_notice_id = "notice", notices = {
          notice = { epoch_id = "epoch", provider = "p", model = "a", history_id = { 1 } },
        } } } }
  end
  snapshot()
  assert(turn.request == "request")
  return actor, node, trace, snapshot
end

for _, source in ipairs({ "usage", "completed", "result", "nested", "exact" }) do
  local actor, node, trace = start()
  if source == "usage" then
    actor.receive { kind = provider.event.kind, event = "usage", provider = "p", conversation_id = node.id,
      request_id = "request", latest_response_usage = measured }
  end
  local body = { kind = provider.event.kind, event = source == "result" and "result" or "completed",
    provider = "p", conversation_id = node.id, request_id = "request", result = { usage = { total_tokens = 20 } } }
  if source == "completed" or source == "result" then body.latest_response_usage = measured end
  if source == "nested" then body.result.latest_response_usage = measured end
  actor.receive(body)
  actor.success(node, body, function(value) trace.value = value end)
  assert(trace.value.total_tokens == 20)
  assert(#trace.writes == ((source == "nested" or source == "exact") and 1 or 0), source)
end

for _, outcome in ipairs({ "failed", "completed" }) do
  local actor, node, trace, snapshot = start()
  actor.success(node, { request_id = "request" }, function() end)
  actor.split(node, { { id = "self", name = "self_compact", args = {} } })
  node.selection = { provider = "p", model = "b" }
  actor.after_siblings(node, function() error("resumed cancelled round") end, error)
  snapshot()
  local request = trace.last
  assert(request.kind == conversation.context_compact_request.kind and request.model == "a")
  actor.cancel(node, function()
    assert(not trace.closed and #trace.messages == 1)
    trace.closed = true
  end)
  assert(trace.last.kind == conversation.context_compact_cancel.kind and trace.last.request_id == request.request_id)
  actor.receive { kind = conversation.context_compact_accepted.kind, conversation_id = node.id, request_id = request.request_id }
  actor.receive { kind = conversation.context_compact_cancelled.kind, conversation_id = node.id, request_id = request.request_id }
  local event = { kind = "context_compaction_" .. outcome, request_id = request.request_id, conversation_id = node.id,
    epoch_id = "epoch", provider = "p", model = "b", history_id = { 1 }, sequence = 4 }
  if outcome == "failed" then event.error = { code = "compaction_interrupted" } end
  actor.receive { kind = conversation.fact_recorded.kind, event = event }
  assert(not trace.closed and #trace.messages == 0)
  event.model = "a"
  actor.receive { kind = conversation.fact_recorded.kind, event = event }
  actor.receive { kind = conversation.fact_recorded.kind, event = event }
  assert(trace.closed and #trace.messages == 1)
  if outcome == "failed" then assert(trace.messages[1].error == "compaction_interrupted")
  else assert(nefor.json.decode(trace.messages[1].content).request_id == request.request_id) end
end
